//! Engine bootstrap glue for the console front-end (item `w9x-bins-runner`).
//!
//! The C++ `IfcLoadFile` (`consolemain.cc:46`) hands a file path to
//! `ArchitectureCapability::findCapability`, builds the leaf `Architecture`
//! (`XmlArchitecture`), and runs `Architecture::init` — the whole
//! `restoreFromSpec`/`buildTranslator`/`buildTypegrp`/`buildAction` chain.  In
//! the kuna Rust port that chain is assembled by the XML frontend
//! ([`XmlArchitecture`]) through `build_translator`, then
//! [`Architecture::init_post_engine`] (the merged `w9x-arch-engine-glue` item),
//! which the integration-test `decompile_e2e.rs` `bootstrap()` proved end to
//! end.  This module lifts that bootstrap into a reusable shape so the two
//! console paths — the interactive `decomp_dbg` `load file` command and the
//! datatest harness `buildProgram` — drive the **same** real engine assembly.
//!
//! ## What `load file` accepts
//!
//! `load file <path>` accepts ELF, PE, Mach-O, COFF, UEFI TE, and the XML
//! `<binaryimage>` format used by the datatests. Object formats use
//! [`ObjectLoadImage`], TE uses its direct stripped-header mapping, and XML keeps
//! the corpus bootstrap. Headerless images use the separate `load raw` command.
//!
//! ## Symbol resolution (the `readLoaderSymbols`/`queryFunction` hook)
//!
//! The W4 symbol-table population from the loader (`Architecture::readLoaderSymbols`
//! → `Scope::addFunction`) and `Scope::queryFunction` are later port items.  The
//! `<binaryimage>` itself carries `<symbol>` records (name + address), and the
//! opened [`LoadImageXml`] exposes them via `open_symbols`/`get_next_symbol`.
//! This module reads those records once (at `load file`) into a name→address
//! table on the [`ConsoleProgram`], so `load function <name>` resolves a
//! function entry the faithful way (the binaryimage's own symbol records, which
//! is precisely what `readLoaderSymbols` reads).

mod lazy_inventory;
mod kuna_thunknames;
mod kuna_signature_names;
mod kuna_crtnames;
mod kuna_interiorflow;
mod kuna_boundaries;
mod kuna_seededentry;
pub(crate) mod kuna_carmel;

pub use kuna_boundaries::BoundaryReport;
pub use kuna_seededentry::EntrySeed;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::marshal::IdRegistry;
use kuna_base::space::{AddrSpace, AddrSpaceManager};
use kuna_base::types::int4;
use kuna_base::xml::{DocumentStorage, Element};

use kuna_decomp::architecture::Architecture;
use kuna_decomp::database::PrototypeSource;
use kuna_decomp::fspec::PrototypePieces;
use kuna_decomp::kuna_bytehonest::exported_type_name;
use kuna_decomp::options::register_option_elements;
use kuna_decomp::raw_arch::RawBinaryArchitectureCapability;
use kuna_decomp::kuna_memoryspecs::{IntoSpecRoot, SpecRoot};
use kuna_decomp::kuna_loadoptions::LoadOptions;
use kuna_decomp::sleigh_arch::{register_sleigh_arch_ids, LanguageDatabase, SleighArchitecture};
use kuna_decomp::xml_arch::XmlArchitectureCapability;

use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use kuna_sleigh::kuna_mappedimage::{MappedBytes, MappedLoadImage};
use kuna_sleigh::loadimage::{section_flags, LoadImage, LoadImageFunc, LoadImageSection};
use kuna_analysis::kuna_imageview::{object_architecture, MappedView};
use kuna_analysis::loadimage_object::{is_arm32_language, ObjectLoadImage, PE_MACHINES};
use kuna_analysis::loadimage_mz::{is_mz_dos_image, MzImage, MZ_LANGUAGE};
use kuna_analysis::flirt::kuna_rustprofiles::{ImageReport as RustProfileReport, Request as RustProfileRequest};
use kuna_analysis::loadimage_te::{is_te_image, TeLoadImage, TE_PROBE_LEN};
use kuna_analysis::listing::{kuna_rawdiscover::RawDiscovery, Listing};
use kuna_sleigh::loadimage_xml::LoadImageXml;
use kuna_sleigh::loadimage_xml::register_loadimage_xml_ids;
use kuna_sleigh::translate::register_translate_ids;

use crate::entry_selector::{parse_number, ObjectSectionLocation};
pub use kuna_analysis::kuna_namesource::{NameOrigin, NameSource};
pub use crate::kuna_bootstrap::{Bootstrap, LanguageSource};
pub use crate::kuna_loadmap::{LoadEntry, LoadMap, LoadRegion, RegionBytes, VectorTable};
pub use kuna_sleigh::kuna_operandpieces::{OperandPiece, PieceKind, StructuredAssembly};
pub use crate::entry_selector::{
    DataName, EntryLookupError, EntryProvenance, EntrySelector, FunctionEntry, NameSuggestion,
    ObjectLocation,
};

/// Who states a fact about a function: the loader's symbol table, or the
/// caller, whose declaration outranks it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Declarer {
    Loader,
    Caller,
}

/// A function the caller is about to declare at `entry`, with the byte
/// extent it states, so its effect on installed facts is checked before it
/// is made.
#[derive(Clone, Copy)]
pub(crate) struct PendingFunction {
    pub entry: u64,
    pub size: Option<u64>,
}

/// One function symbol discovered in the `<binaryimage>` (name → entry address).
#[derive(Debug, Clone)]
struct ProgramSymbol {
    ordinal: u64,
    name: String,
    addr: Address,
    object_location: Option<ObjectLocation>,
    binding: Option<String>,
    provenance: EntryProvenance,
    /// (kuna) What states `name`, and its spelling there; `None` for a name
    /// the stream records again for a function symbol whose source the engine
    /// cannot state ([`ConsoleProgram::known_name_origin`]).
    origin: Option<NameOrigin>,
}

/// (kuna) The console's function-symbol stream: the records in registration
/// order, plus an index from each name to the slots holding it.
///
/// Registration is "last registration of a name wins". Written as a
/// `Vec::retain` scan it costs one string compare per live record every time a
/// symbol is registered — quadratic in the number of registered symbols, and
/// the analysis tier registers one per discovered function, so an 18 MB PE with
/// 33k of them spends minutes there. The generated `sub_<hex>` names all share a
/// length and a prefix, so the compare never short-circuits on the length and a
/// real byte compare runs at every visit.
///
/// Here a registration tombstones that name's indexed slots and appends, both
/// O(1). Iteration skips the tombstones and so yields exactly the sequence
/// `retain` + `push` left behind, which is the correctness requirement: every
/// consumer above reads this stream in order.
#[derive(Debug, Default)]
struct SymbolStream {
    /// Registration order, with a tombstone wherever a record was replaced.
    records: Vec<Option<ProgramSymbol>>,
    /// The live slots of each name, ascending. A tombstoned slot is never
    /// listed: `remove_name` drops the whole entry as it tombstones.
    by_name: HashMap<String, Vec<usize>>,
    live: usize,
    /// Changes with every mutation; [`ConsoleProgram::function_entries_shared`]
    /// keys its cache on it.
    revision: u64,
}

/// Process-wide revisions, so a replaced stream never repeats an earlier key.
static NEXT_REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_revision() -> u64 {
    NEXT_REVISION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl SymbolStream {
    fn from_loader(records: Vec<ProgramSymbol>) -> Self {
        let mut stream = Self::default();
        for record in records {
            stream.push(record);
        }
        stream
    }

    fn push(&mut self, mut sym: ProgramSymbol) {
        sym.ordinal = next_revision();
        self.by_name.entry(sym.name.clone()).or_default().push(self.records.len());
        self.records.push(Some(sym));
        self.live += 1;
        self.revision = next_revision();
    }

    /// Tombstone every record named `name` — the `retain(|s| s.name != name)`
    /// half of a registration.
    fn remove_name(&mut self, name: &str) {
        let Some(stale) = self.by_name.remove(name) else { return };
        self.revision = next_revision();
        for slot in stale {
            if self.records[slot].take().is_some() {
                self.live -= 1;
            }
        }
        self.compact();
    }

    /// Tombstone the records named `name` at `addr`, leaving that name's records
    /// at other addresses live.
    fn remove_name_at(&mut self, name: &str, addr: &Address) {
        let Some(slots) = self.by_name.get_mut(name) else { return };
        self.revision = next_revision();
        let records = &mut self.records;
        let mut removed = 0;
        slots.retain(|&slot| {
            let here = records[slot].as_ref().is_some_and(|record| record.addr == *addr);
            if here {
                records[slot] = None;
                removed += 1;
            }
            !here
        });
        if slots.is_empty() {
            self.by_name.remove(name);
        }
        self.live -= removed;
        self.compact();
    }

    /// (kuna, issue #1971) Tombstone every live record `keep` rejects, visiting
    /// them in iteration order.
    fn retain(&mut self, mut keep: impl FnMut(&ProgramSymbol) -> bool) {
        let mut removed = 0;
        for slot in &mut self.records {
            if slot.as_ref().is_some_and(|record| !keep(record)) {
                *slot = None;
                removed += 1;
            }
        }
        if removed == 0 {
            return;
        }
        self.live -= removed;
        let records = &self.records;
        self.by_name.retain(|_, slots| {
            slots.retain(|&slot| records[slot].is_some());
            !slots.is_empty()
        });
        self.revision = next_revision();
        self.compact();
    }

    /// Reclaim the tombstones once they outnumber the live records, so iteration
    /// stays O(live) however many times a name is re-registered. Rebuilding is
    /// O(live) and cannot recur until as many records are pushed again, so the
    /// amortized cost per registration stays constant. Live records keep their
    /// relative order, which is the order iteration reports.
    fn compact(&mut self) {
        if self.records.len() < 64 || self.live * 2 > self.records.len() {
            return;
        }
        let kept: Vec<ProgramSymbol> = self.records.drain(..).flatten().collect();
        self.by_name.clear();
        self.live = 0;
        for record in kept {
            self.push(record);
        }
    }

    fn len(&self) -> usize {
        self.live
    }

    /// The first record of `name`, matching the `iter().find()` this replaced —
    /// the loader can read two records under one name and that picks the earlier.
    fn lookup(&self, name: &str) -> Option<&ProgramSymbol> {
        self.slots_of(name).next()
    }

    fn stdarg_clash(&self) -> Option<&str> {
        kuna_decomp::kuna_varargsave::STDARG_NAMES.iter()
            .filter_map(|name| self.lookup(name))
            .min_by_key(|s| s.ordinal)
            .map(|s| s.name.as_str())
    }

    /// The first record of `name` sitting at `addr`, if any.
    fn lookup_at(&self, name: &str, addr: &Address) -> Option<&ProgramSymbol> {
        self.slots_of(name).find(|record| record.addr == *addr)
    }

    fn slots_of(&self, name: &str) -> impl Iterator<Item = &ProgramSymbol> {
        self.by_name
            .get(name)
            .into_iter()
            .flatten()
            .filter_map(|&slot| self.records[slot].as_ref())
    }

    fn iter(&self) -> impl Iterator<Item = &ProgramSymbol> {
        self.records.iter().flatten()
    }
}

pub use kuna_analysis::loadimage_object::ObjectSectionMetadata as ProgramSectionMetadata;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramImageMetadata {
    pub entry: Option<u64>,
    pub sections: Vec<ProgramSectionMetadata>,
    /// (kuna, issue #1971) The static image base of a linked object image
    /// ([`kuna_analysis::loadimage_object::static_image_base`]); `None` for
    /// every other input.
    pub image_base: Option<u64>,
}

/// Which loader produced the program. Capability follows the container, not
/// the language: only an object-format input has the `object::File` view the
/// Listing discovery tier re-parses the file for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProgramContainer {
    /// The datatest `<binaryimage>` XML corpus format.
    Xml,
    /// ELF, PE, Mach-O, or COFF through the `object` crate.
    Object,
    /// A headerless byte image at a caller-supplied base.
    Raw,
    /// A UEFI TE image through its own bounded parser.
    Te,
}

/// A mixed-ARM container entry with the Thumb bit set, awaiting the
/// `entrythumbflow` walk at the analysis commit (after byte overlays).
struct PendingEntryThumb {
    /// Initialized executable spans, including overlays applied before the walk.
    executable_ranges: Vec<(u64, u64)>,
    entry: u64,
}

/// One unmodified operation emitted by SLEIGH for a machine instruction.
pub struct RawPcodeOp {
    pub opcode: &'static str,
    pub output: Option<RawPcodeVarnode>,
    pub inputs: Vec<RawPcodeVarnode>,
}

/// A SLEIGH address-space, offset and byte-size tuple.
#[derive(PartialEq, Eq)]
pub struct RawPcodeVarnode {
    pub space: String,
    pub offset: u64,
    pub size: u32,
}

impl From<&VarnodeData> for RawPcodeVarnode {
    fn from(v: &VarnodeData) -> Self {
        Self {
            space: v.space.as_ref().map_or("<none>", |s| s.get_name()).to_string(),
            offset: v.offset,
            size: v.size,
        }
    }
}

#[derive(Default)]
struct RawPcodeEmit(Vec<RawPcodeOp>);

impl kuna_sleigh::translate::PcodeEmit for RawPcodeEmit {
    fn dump(
        &mut self,
        _: &Address,
        opcode: OpCode,
        output: Option<&VarnodeData>,
        inputs: &[VarnodeData],
    ) {
        self.0.push(RawPcodeOp {
            opcode: kuna_num::opcodes::get_opname(opcode),
            output: output.map(RawPcodeVarnode::from),
            inputs: inputs.iter().map(RawPcodeVarnode::from).collect(),
        });
    }
}

/// (kuna) Every FIXED address a RANGE of instructions names, in the two flavours
/// a listing needs to tell code from data.
///
/// One value is filled by many [`ConsoleProgram::add_fixed_refs_at`] calls. Each
/// op is read as SLEIGH emits it and never copied: a whole-image listing walks
/// millions of them and keeps an address from very few.
pub struct FixedRefs {
    /// `(address, width)` for each read of an address an instruction spelled
    /// out. The width is what was READ, not the size of the address varnode.
    pub reads: Vec<(u64, u32)>,
    /// Every address a `BRANCH`/`CBRANCH`/`CALL` named outright.
    pub flow_targets: Vec<u64>,
    /// (kuna, `linear-disassembly-silently-skips`) Does the instruction handed
    /// to the LAST [`ConsoleProgram::add_fixed_refs_at`] call have a
    /// fall-through successor? False only where its last p-code op is
    /// `BRANCH`/`BRANCHIND`/`RETURN`, the `xref_control_flow` rule
    /// (`decompiler/cpp/flow.cc`, ported at `p2_lift/flow.rs`): fall-through is
    /// decided by the LAST op, never by the first, so a multi-op instruction
    /// that branches early still falls through. An instruction that did not
    /// decode leaves this `true` — a caller that learned nothing must not read
    /// that as a dead end.
    pub falls_through: bool,
}

impl Default for FixedRefs {
    fn default() -> Self {
        Self {
            reads: Vec::new(),
            flow_targets: Vec::new(),
            falls_through: true,
        }
    }
}

/// Where an instruction's last p-code op so far leaves the straight line. A
/// jump is judged once the instruction's length is known.
enum LineEnd {
    Continues,
    Stops,
    JumpsTo(u64),
}

/// Collects one instruction's references into a [`FixedRefs`]. Until
/// [`Self::finish`] they are provisional, and [`Self::discard`] drops them.
struct FixedRefSink<'a> {
    refs: &'a mut FixedRefs,
    /// The listed space.
    listed: &'a Rc<AddrSpace>,
    first_read: usize,
    first_target: usize,
    end: LineEnd,
}

impl kuna_sleigh::translate::PcodeEmit for FixedRefSink<'_> {
    /// Project one op onto the two reference lists.
    ///
    /// A read is harvested in the two shapes SLEIGH spells one in: a `LOAD`
    /// whose address input is a constant (`ldr r3,[0x8458]`) and a direct memory
    /// varnode in the listed space (`mov eax,[0x404018]`). The width is
    /// the width of the ACCESS — a `LOAD`'s address varnode is pointer-sized
    /// whatever the access is, so `ldrh r0,[0x1003c]` must not read as a
    /// pointer-sized one. The `in0` slot of `LOAD`/`STORE`/`CALLOTHER` and of
    /// every flow op is skipped: it carries a space id or a destination, not an
    /// address that is read.
    fn dump(
        &mut self,
        _addr: &Address,
        opc: OpCode,
        outvar: Option<&VarnodeData>,
        vars: &[VarnodeData],
    ) {
        let is_constant = |vn: &VarnodeData| {
            vn.space
                .as_ref()
                .is_some_and(|s| s.get_type() == kuna_base::space::spacetype::IPTR_CONSTANT)
        };
        let listed = self.listed;
        let flow = matches!(
            opc,
            OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_CALL
        );
        let target = vars.first().filter(|vn| flow && !is_constant(vn)).map(|vn| vn.offset);
        self.refs.flow_targets.extend(target);
        for (i, vn) in vars.iter().enumerate() {
            let target_slot = i == 0
                && (flow
                    || matches!(
                        opc,
                        OpCode::CPUI_LOAD | OpCode::CPUI_STORE | OpCode::CPUI_CALLOTHER
                    ));
            if target_slot {
                continue;
            }
            let offset = if i == 1 && opc == OpCode::CPUI_LOAD && is_constant(vn) {
                // The space id selects the memory and the pointer counts
                // its words. Direct storage offsets already count bytes.
                if vars[0].offset != listed.get_index() as u64 {
                    continue;
                }
                let Some(byte) = vn.offset.checked_mul(u64::from(listed.get_word_size())) else {
                    continue;
                };
                byte
            // Space identity is pointer identity throughout the engine, so match
            // on the `Rc`, never on the space's name or index.
            } else if vn.space.as_ref().is_some_and(|space| Rc::ptr_eq(space, listed)) {
                vn.offset
            } else {
                continue;
            };
            // The width of the ACCESS, which for a `LOAD` is its output and
            // NOT its address varnode -- SLEIGH gives `ldrh r0,[0x1003c]` a
            // pointer-sized `ram` address and a 2-byte output, and reading
            // the address would call a halfword read a word.
            let width = match opc {
                OpCode::CPUI_LOAD if i == 1 => outvar.map(|o| o.size),
                OpCode::CPUI_STORE => None,
                _ => Some(vn.size),
            };
            if let Some(width) = width {
                self.refs.reads.push((offset, width));
            }
        }
        // Fall-through is the LAST-op test, never the first: an instruction
        // falls through unless its final op is BRANCH / BRANCHIND / RETURN, and
        // one that emitted no ops at all falls through
        // (`p2_lift/flow.rs::xref_control_flow`, the `isfallthru` tail). Two
        // BRANCHes are not dead ends: one into the CONSTANT space, which is
        // p-code-relative and lands inside this same instruction, and one whose
        // destination IS the fall-through address -- SLEIGH gives the x86
        // get-PC idiom `E8 00000000` its own `goto rel32` constructor
        // (`ia.sinc`, the `simm32=0` CALL), so the straight line does continue
        // at the next address.
        self.end = match opc {
            OpCode::CPUI_BRANCH => match (target, vars.first()) {
                (Some(target), _) => LineEnd::JumpsTo(target),
                (None, Some(_)) => LineEnd::Continues,
                (None, None) => LineEnd::Stops,
            },
            OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN => LineEnd::Stops,
            _ => LineEnd::Continues,
        };
    }
}

impl<'a> FixedRefSink<'a> {
    fn new(refs: &'a mut FixedRefs, listed: &'a Rc<AddrSpace>) -> Self {
        let (first_read, first_target) = (refs.reads.len(), refs.flow_targets.len());
        Self { refs, listed, first_read, first_target, end: LineEnd::Continues }
    }

    /// Settle what depends on the instruction's length.
    ///
    /// `fall_through` (`vma + len`) is not kept as a flow target, for the
    /// same reason the reference walk declines it as a value:
    /// every conditionally-executed ARM instruction lowers to a `CBRANCH` over
    /// its own body, so its successor is named by a flow op whatever it is.
    /// Counted, that would mark the word after every predicated instruction as a
    /// branch label — and a literal pool is a run of them.
    ///
    /// This also settles [`FixedRefs::falls_through`], so a caller stepping a
    /// listing learns where the straight line ends without decoding it a second
    /// time.
    fn finish(self, fall_through: u64) {
        let targets = &mut self.refs.flow_targets;
        let mut kept = self.first_target;
        for i in self.first_target..targets.len() {
            if targets[i] != fall_through {
                targets[kept] = targets[i];
                kept += 1;
            }
        }
        targets.truncate(kept);
        self.refs.falls_through = match self.end {
            LineEnd::Continues => true,
            LineEnd::Stops => false,
            LineEnd::JumpsTo(target) => target == fall_through,
        };
    }

    /// An instruction that did not decode is no evidence and no dead end.
    fn discard(self) {
        self.refs.reads.truncate(self.first_read);
        self.refs.flow_targets.truncate(self.first_target);
        self.refs.falls_through = true;
    }
}

/// (kuna) A one-shot [`PcodeEmit`](kuna_sleigh::translate::PcodeEmit) sink:
/// `Translate::one_instruction` dumps exactly one instruction's p-code, each
/// op captured here as opcode + first input (the single-instruction pcode
/// analogue of [`ConsoleProgram::disassemble_at_into`], mirroring
/// `kuna_analysis`'s `listing/decode.rs::OpCapture` — `in0` is all
/// [`ConsoleProgram::lone_jump_target`]'s shape tests need).
#[derive(Default)]
struct OneShotPcodeEmit {
    ops: Vec<(OpCode, Option<VarnodeData>)>,
}

impl kuna_sleigh::translate::PcodeEmit for OneShotPcodeEmit {
    fn dump(
        &mut self,
        _addr: &Address,
        opc: OpCode,
        _outvar: Option<&VarnodeData>,
        vars: &[VarnodeData],
    ) {
        self.ops.push((opc, vars.first().cloned()));
    }
}

/// The kind of control transfer an instruction makes, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FlowKind {
    Return,
    JumpInd,
    Jump,
    CondJump,
    Call,
    CallInd,
}

impl FlowKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FlowKind::Return => "return",
            FlowKind::JumpInd => "jumpind",
            FlowKind::Jump => "jump",
            FlowKind::CondJump => "cjump",
            FlowKind::Call => "call",
            FlowKind::CallInd => "callind",
        }
    }
}

/// [`ConsoleProgram::insn_flow`]'s answer: how one instruction passes control on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsnFlow {
    pub kind: FlowKind,
    pub targets: Vec<u64>,
}

/// The console's loaded program: the engine assembly (C++ `dcp->conf`, an
/// `XmlArchitecture : Architecture`) plus the console-owned marshaling registry
/// and option database the `option` command needs.
///
/// In C++ `dcp->conf` IS the leaf `Architecture` (the `XmlArchitecture`
/// subobject); the Rust leaf [`XmlArchitecture`] owns the `Architecture` base,
/// reachable via [`Self::arch_mut`].  The `IdRegistry`/`OptionDatabase` are the
/// process globals the C++ `ElementId::find` + `dcp->conf->options->set` read; we
/// keep them on the program so the console can resolve an option name to its
/// element id and dispatch it against the real architecture.
pub struct ConsoleProgram {
    pub(crate) callwide: crate::kuna_callwide::State,
    /// The engine assembly (owns the `Architecture` god object).  Both the XML
    /// `<binaryimage>` frontend and the real-ELF frontend slice their leaf
    /// architecture back to this `SleighArchitecture` once the loader is opened
    /// and handed to the engine, so the console program is loader-agnostic.
    arch: SleighArchitecture,
    /// The marshaling id registry (C++ `ElementId` global table) for option-name
    /// resolution.
    registry: IdRegistry,
    /// The program's function symbols (name → entry address), installed through
    /// the `readLoaderSymbols` hook. Object/XML names are collected at load;
    /// synthetic input names are collected after options are applied.
    symbols: SymbolStream,
    anonymous_entries: Vec<(u64, u64)>,
    anonymous_symbols: std::cell::OnceCell<Vec<ProgramSymbol>>,
    /// Entry addresses awaiting synthetic names. Raw and TE inputs have no
    /// source names, so their names are generated at `read symbols`, after the
    /// CLI has applied options such as `namestyle`.
    pending_synthetic_entries: Vec<Address>,
    /// (kuna) Names a memory map gave some of [`Self::pending_synthetic_entries`],
    /// keyed by entry offset; the rest take generated names.
    pending_entry_names: BTreeMap<u64, String>,
    /// Secondary-space public names from a located image, including aliases.
    located: Option<Box<kuna_carmel::Located>>,
    /// (kuna) The origin of each function symbol's name that no
    /// [`ProgramSymbol`] records: an import slot's, by slot address, where
    /// the loader's record of the slot names the same import.
    unrecorded_names: BTreeMap<u64, NameOrigin>,
    /// (kuna) Auto-generated CMSIS handler names from a memory map's vector
    /// tables, applied at commit only when no explicit entry name (after
    /// sanitization) claims the target or the name.
    pending_table_names: BTreeMap<u64, String>,
    /// (kuna) Half-open byte spans of declared vector tables excluded from
    /// raw linear call-target sweeps so pointer words are not decoded as code.
    raw_excluded_spans: Vec<(u64, u64)>,
    /// Original-to-synthetic section map for relocatable objects.
    object_sections: Vec<ObjectSectionLocation>,
    /// A human-readable description of the loaded program (C++
    /// `conf->getDescription()`).
    description: String,
    /// The loader family that produced this program.
    container: ProgramContainer,
    /// Container metadata retained for format-neutral consumers such as project
    /// export. Loaders that do not publish a container entry and named sections
    /// leave this absent.
    image_metadata: Option<ProgramImageMetadata>,
    selected_fileset_entry: bool,
    /// (kuna) Where the image's `$a`/`$t` mapping symbols state an instruction
    /// set, sorted. Empty in a stripped image, whose modes are inferred.
    mode_symbols: Vec<u64>,
    /// (kuna) Per-pass analysis facts stashed at load (real-ELF path only),
    /// keyed by `AnalysisPass::id`, awaiting the gated commit at `read symbols`.
    ///
    /// The commit is **deferred** out of `bootstrap_from_object` so it runs AFTER the
    /// per-pass `--option <id> on|off` flags are applied (the CLI emits the
    /// `option` lines before `read symbols`). `IfcReadSymbols` consults each pass's
    /// enable flag on the `Architecture` and commits only the enabled passes'
    /// facts (see [`commit_analysis_passes`]). Empty on the XML datatest path (no
    /// analysis tier runs), so the gated commit is a faithful no-op there. The
    /// stash is drained on commit so a second `read symbols` does not re-commit.
    pending_analysis: Vec<(&'static str, kuna_analysis::pass::AnalysisOutput)>,
    /// Mixed-ARM TE entry evidence awaiting the post-overlay decode walk.
    pending_entry_thumb: Option<PendingEntryThumb>,
    /// (kuna) The engine default code space captured at load, used to build the
    /// `Address`es when the stashed analysis facts are committed at `read symbols`.
    analysis_code_space: Option<Rc<AddrSpace>>,
    /// (kuna) DWARF stack-LOCAL recommendations parked at the analysis commit
    /// (`commit_analysis_output`, DWARF subtask 3), keyed by owning-function entry
    /// VMA. Each is `(name, type, stack_offset)`; the entry's `Vec` is the function's
    /// locals. `IfcDecompile` looks the function up by its entry address and appends
    /// these (built into stack-space `map addr` symbol specs by [`Self::dwarf_locals_for`])
    /// to the `mapped_symbols` it threads through `decompile_func_full_with_override_dyn`,
    /// so the rebuilt `Funcdata`'s `ScopeLocal` is re-seeded with each as a
    /// typelock|namelock stack symbol — the same path the console `map addr` directive
    /// uses. Real-ELF DWARF path only (empty on the XML datatest path).
    dwarf_locals: HashMap<u64, Vec<crate::kuna_dwarfstack::Local>>,
    /// (kuna `libctypes glibc`) Did the load-time `libctypes` pass install the
    /// published glibc x86-64 field layouts on THIS image?
    ///
    /// The pass answers that at `load file`, where it still has the object file
    /// and can check the target (`glibc::target_is_glibc_x86_64`). A
    /// `--define-function 0x..=fopen` directive mints the same named aggregate
    /// much later, with the object gone, and must not re-decide: a MIPS32 or musl
    /// image also defines a `stat` whose first member is `st_dev`, so the program
    /// alone cannot tell whose libc it is. This carries the pass's answer across.
    /// `false` on every path with no analysis tier (the XML datatests), which is
    /// the opaque shell — what `--option libctypes opaque` gives.
    libctypes_glibc: bool,
    /// (kuna `libctypes`) The load-time pass refused this image because the
    /// named aggregates' widths are not its ABI's
    /// (`AnalysisOutput::libctypes_refused`). A declared name then gets the
    /// width-stable `void *` signature, exactly as an imported one did. `false`
    /// on every path with no analysis tier.
    libctypes_refused: bool,
    /// (kuna `libctypes`) The load-time pass admitted the LP64-portable set on
    /// a non-x86-64 image (`AnalysisOutput::libctypes_lp64_portable`). A
    /// declared name then resolves under [`LibcNaming::Lp64Portable`], not the
    /// x86 table.
    libctypes_lp64_portable: bool,
    /// (kuna `libctypes`) The load-time pass resolved a non-x86-64 LP64 image
    /// under explicit `opaque` (`AnalysisOutput::libctypes_lp64_opaque`):
    /// restricted portable names as fieldless shells.
    libctypes_lp64_opaque: bool,
    /// (kuna `libctypes`) The load-time pass resolved an AArch64 bionic image
    /// (`AnalysisOutput::libctypes_bionic_aarch64`): the portable set plus the
    /// measured bionic overlay rows.
    libctypes_bionic_aarch64: bool,
    /// (kuna) Whose C library a declared name follows, read off the image at load.
    libc_platform: kuna_analysis::protos::kuna_libcsigs::LibcPlatform,
    mips_library_vetoes: BTreeSet<u64>,
    /// (kuna) What became of each configured `.fid` database at the last
    /// analysis commit (`AnalysisOutput::fid_databases`). Empty when the FID
    /// pass did not run or no database was configured.
    fid_databases: Vec<kuna_analysis::fid::kuna_fidapply::FidDbReport>,
    rust_profile_request: Option<RustProfileRequest>,
    rust_profile_apply: bool,
    rust_profile_image_modified: bool,
    rust_profile_report: Option<RustProfileReport>,
    /// (kuna) The image bytes + path stashed at load for the **deferred Listing
    /// build** (the Listing/xref PR6 build-timing fix). The Listing is gated on
    /// `--option listing on`, a flag the live CLI sets AFTER `load file` (before
    /// `read symbols`), so it cannot be built at load (the flag is still default-off
    /// there). Instead `commit_pending_analysis` (reached at `read symbols`, after
    /// the flag is applied) re-parses these bytes, builds the Listing, and runs the
    /// Listing-consumer passes (e.g. discovered-no-return). `None` on the XML
    /// datatest path (no Listing tier), so the gated build is a structural no-op
    /// there. Empty/`None` when the listing flag is off ⇒ zero cost.
    analysis_image:
        Option<(String, kuna_analysis::image_bytes::ImageBytes, kuna_analysis::loader::ImportProofMemo)>,
    /// (kuna `armframes`) The whole-image frame recovery: set before the commit,
    /// it is replayed instead of searched; after it, the record that commit made.
    arm_frames: Option<kuna_analysis::aif::kuna_framereplay::ArmFrameReplay>,
    /// The cold-entry scan can rule out all candidates. Preserve that result too.
    cold_entries: Option<Vec<u64>>,
    /// (kuna) The loader's defined `STT_OBJECT` data symbols as `(addr, name,
    /// size)`, read from `.symtab`/`.dynsym` at load
    /// ([`ObjectLoadImage::data_symbols`]) and installed as named globals by
    /// [`commit_analysis_output`].
    ///
    /// This is **loader markup**, not an analysis pass: it is the data twin of the
    /// funcsym stream `read_loader_symbols` already installs. The stream is
    /// collected at `load file` but committed at `read symbols`. It is
    /// installed at the analysis commit rather than eagerly
    /// at bootstrap purely for *precedence*: a DWARF-described global and a
    /// detected string literal both claim their address first, and this arm only
    /// fills the addresses neither covered (which is where the imported libc
    /// objects — `optind`, `stdin`, `stdout`, `optarg` — live). Empty on the XML
    /// datatest path and for a relocatable object.
    loader_data_objects: Vec<(u64, String, u64)>,
    /// (kuna) Lookup-only data names, `(addr, name)`: a PE or Mach-O image's
    /// data exports, and the symbol table's spelling of each demangled
    /// `loader_data_objects` entry (`_ZN2ns7counterE` for `ns::counter`).
    loader_data_lookup_names: Vec<(u64, String)>,
    /// (kuna) Each demangled loader data name with its symbol-table spelling,
    /// `(addr, name, raw)`, for [`Self::use_linkage_data_names`].
    loader_data_spellings: Vec<(u64, String, String)>,
    /// (kuna `mzsweep`) An MS-DOS executable's relocated module and relocation
    /// words, the evidence its raw-image call sweep reads.
    mz_evidence: Option<kuna_analysis::listing::kuna_mzsweep::MzEvidence>,
    /// Proven raw-image flow ends, entry VMA -> exclusive end (`kuna_rawextent`).
    /// They shorten the inventory clip on ARM32 and x86 real-mode raw images.
    flow_ends: Option<BTreeMap<u64, u64>>,
    data_name_aliases: HashMap<String, u64>,
    /// (kuna) **Caller-declared function extents**, entry VMA → byte size — what
    /// the console `function bounds <start> <end>` and the CLI
    /// `kuna --define-function <start>-<end>` assert, and the only place kuna
    /// carries "function F spans [start,end)" at all. (`map function` still
    /// ignores its size argument; only these two surfaces write here.)
    ///
    /// Consulted by every later load of that entry (`load function`, `load addr`,
    /// the whole-binary loop) so the declaration outlives the one command that
    /// made it, and by [`crate::funcextent`] so the inventory reports what the
    /// caller asserted rather than the address-contiguous clip it guesses.
    /// Non-zero sizes only: a bare declaration with no extent leaves the entry
    /// unbounded, which is the engine-wide `UNBOUNDED_SIZE` default.
    declared_extents: BTreeMap<u64, int4>,
    /// (kuna) **Caller-declared function entries**, entry VMA — every address a
    /// caller asserted a function at through `function bounds` /
    /// `--define-function`, extent or no extent.
    ///
    /// Separate from [`Self::declared_extents`] because a bare declaration
    /// carries no size and would otherwise be indistinguishable from a
    /// discovered entry. What reads it is the whole-binary target list
    /// ([`Self::function_entries_executable`]): a declaration is an assertion
    /// that this address IS a function, so it outranks the section-flag test
    /// that list otherwise filters by.
    declared_entries: BTreeSet<u64>,
    // Keep loader evidence separate from reversible caller declarations.
    ppc32_pc_symbols: Vec<(u64, u64)>,
    ppc32_pc_mappings: BTreeSet<u64>,
    /// (kuna, issue #1971) The `--boundaries` ranges and what they dropped
    /// (`kuna_boundaries`). Empty unless the caller listed ranges.
    exact_boundaries: kuna_boundaries::ExactBoundaries,
    /// Sorted entries of the loader's own function symbols, before discovery
    /// registers any: the image's declaration of where its functions start.
    /// ISA bits are cleared.
    loader_function_entries: Vec<u64>,
    /// Sorted `(part, parent)` entries of the function parts a compiler
    /// split off another function, ISA bits cleared.
    loader_split_parts: Vec<(u64, u64)>,
    /// The largest function size the symbol table states.
    loader_max_size: u64,
    /// (kuna) The name `--define-function <start>[-<end>]=<name>` gave each
    /// declared entry, keyed by the same normalized VMA as
    /// [`Self::declared_entries`].
    ///
    /// The declaration is an assertion, so it has to outrank every name
    /// discovery registered at that address -- otherwise which name is reported
    /// is decided by [`entry_name_rank`]'s length tie-break, and an analysis
    /// pass that names the same address something shorter silently wins
    /// (`elfmain` naming a libc-start `main` at an address the caller declared
    /// `stage1`). The discovered names stay as aliases; only the report changes.
    declared_names: BTreeMap<u64, String>,
    /// (kuna, issue #1438) Each declaration measured against the image's byte
    /// map when it was made, keyed by the same normalized VMA as
    /// [`Self::declared_entries`] -- what [`Self::declaration_notes`] warns of.
    declared_bytes: BTreeMap<u64, crate::kuna_declaredbytes::Declaration>,
    /// (kuna `seededentry`) What [`Self::seed_function`] seeded.
    seeded: kuna_seededentry::Seeds,
    /// Changes whenever `declared_names` (it orders canonical entry names) or
    /// `declared_extents` (it sizes them) does.
    declared_revision: u64,
    /// [`Self::function_entries_canonical`] for (symbols revision, declared
    /// revision): name lookups resolve against it without regrouping the image.
    canonical_entries: std::cell::RefCell<Option<(u64, u64, Rc<Vec<FunctionEntry>>)>>,
    /// The name index over [`Self::canonical_entries`] and `loader_aliases`,
    /// built on the first name lookup against those entries.
    entry_names: std::cell::RefCell<Option<(Rc<Vec<FunctionEntry>>, Rc<EntryNames>)>>,
    /// (kuna `--assert`) The caller-supplied assertions this program was loaded
    /// with, in the order they were given -- the one override plane an agent
    /// states facts through (`crate::assertions`).  Empty for every invocation
    /// that passed none, which is what keeps the plane free.
    assertions: Rc<[crate::assertions::Directive]>,
    function_assertion_slots: Rc<[usize]>,
    pub(crate) prototype_checks: crate::kuna_prototype_inputs::Checks,
    /// One slot per [`Self::assertions`] entry: what became of that directive.
    /// `None` until something claims it, so a directive no surface reached is
    /// still distinguishable from one that was applied.
    assertion_outcomes: Vec<Option<crate::assertions::Outcome>>,
    /// Prototypes parked by an `assert prototype <func> <decl>` directive, keyed
    /// by function name -- the in-process twin of the console's
    /// `IfaceDecompData::pending_prototypes` (`parse line extern`).  Consulted by
    /// the decompile loop, because the drive rebuilds the `Funcdata` and the
    /// symbol-table prototype link does not survive that rebuild.
    pending_prototypes: BTreeMap<String, kuna_decomp::fspec::PrototypePieces>,
    pending_prototype_entries: BTreeMap<Address, kuna_decomp::fspec::PrototypePieces>,
    /// Raw-input address-unit width and whether bit zero is an ARM state bit.
    raw_address_units: Option<(u64, bool)>,
    /// (kuna) A memory map's bytes; `None` unless the program was loaded from
    /// a memory map.
    memory_map: Option<Arc<MappedBytes>>,
    /// (kuna) A memory map's bytes in each memory it maps, by space index: the
    /// code space's and those of the memories apart from it.
    mapped_spaces: Vec<(int4, Arc<MappedBytes>)>,
    /// Explicit raw dumps participate in raw FID discovery, unlike a board
    /// memory map with vector tables, device ranges and synthetic entries.
    pub(crate) raw_dumps: bool,
    /// (kuna) The memory map holds the flash of an Intel HEX file.
    pub(crate) intel_hex: bool,
    /// (kuna) The loader's **import pointer slots** as half-open `[lo, hi)` VMA
    /// ranges — the PE Import Address Table words, read off
    /// `ObjectLoadImage::import_slot_ranges` at bootstrap.
    ///
    /// The loader registers a `FunctionSymbol` at each slot so a
    /// `call dword ptr [slot]` renders the import name, and that is the whole
    /// point of them; the slot is still a pointer word rather than a function
    /// entry, which is what [`Self::function_entries_executable`] reads this for.
    /// Empty on the XML datatest path and for every non-PE image.
    import_slots: crate::kuna_importslots::ImportSlots,
    function_address_aliases: BTreeMap<u64, u64>,
    /// (kuna, issue #666) Does this container decorate a C identifier with a
    /// leading `_` in its symbol table?
    ///
    /// Mach-O does: `int main(void)` is stored as `_main`, so the spelling a
    /// caller reads in the source is not a name the image carries at all. ELF,
    /// PE and COFF-on-x86-64 store the identifier verbatim. A one-bit property
    /// of the image, read from the container magic at bootstrap, so name
    /// resolution ([`ConsoleProgram::resolve_entry`]) can retry the decorated
    /// spelling without guessing at an underscore on every format. `false` on
    /// the XML datatest path and every other container.
    symbol_underscore_prefix: bool,
    /// (kuna) The header-tolerance notes the object bootstrap printed for this
    /// image; see [`ConsoleProgram::load_notes`].
    load_notes: Vec<String>,
    elf_functions: kuna_analysis::loadimage_object::ElfFunctionProvenance,
    /// The names the loader keeps only as aliases, keyed by normalized entry
    /// (`ObjectLoadImage::func_symbol_aliases`).
    loader_aliases: BTreeMap<u64, Vec<String>>,
    /// (kuna) The import each loader-bound stub forwards to, keyed by
    /// normalized entry (`ObjectLoadImage::import_stubs`).
    stub_imports: BTreeMap<u64, String>,
    /// (kuna) The loader's own records of its symbols, for the per-symbol
    /// listings ([`ConsoleProgram::function_symbol_records`],
    /// [`ConsoleProgram::data_symbol_records`],
    /// [`ConsoleProgram::import_slot_records`]).
    loader_records: LoaderRecords,
    /// (kuna) Each data name the analysis tier installed from a name fact.
    analysis_data_names: Vec<DataSymbolRecord>,
}

/// (kuna) One function name the program registered at an entry, as
/// [`ConsoleProgram::function_symbol_records`] lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionSymbolRecord {
    pub name: String,
    /// The entry, Thumb bit folded as [`FunctionEntry::addr`] is.
    pub addr: u64,
    /// What states the name, and its spelling there; `None` where the engine
    /// cannot state it (a function symbol it did not itself register, such as
    /// one a restored symbol database holds).
    pub origin: Option<NameOrigin>,
    /// The binding the symbol table states; `None` where none is read.
    pub binding: Option<String>,
    /// Whether the name is one the loader keeps beside the one the stream
    /// registers at the entry: a second name there, which lookups accept, or
    /// a further spelling of a name there (an instance of a generic function
    /// that identical-code folding put at the entry).
    pub loader_alias: bool,
}

/// (kuna) One part of a range [`ConsoleProgram::byte_runs`] divides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByteRun {
    /// The byte offset from the start of the range.
    pub start: usize,
    pub size: usize,
    /// `None` where the image holds no bytes.
    pub bytes: Option<Vec<u8>>,
}

/// (kuna) One name of a data object, as
/// [`ConsoleProgram::data_symbol_records`] lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataSymbolRecord {
    pub addr: u64,
    pub name: String,
    /// The byte size its source states; `None` where it states none (a Mach-O
    /// `nlist`, a PE export, an ELF symbol whose `st_size` is 0).
    pub size: Option<u64>,
    /// What states the name: the symbol table (a PE's export table among its
    /// tables) or debug information for the binary's own data symbols, the
    /// analysis for a label it composes.
    pub origin: NameOrigin,
    /// The binding the symbol table states; `None` where none is read (a PE
    /// export states none).
    pub binding: Option<String>,
    /// Whether the symbol table gives the name at the address after another:
    /// the loader takes the first name it reads there, in table order, as the
    /// object's data symbol, and each later one is marked (glibc names one
    /// object `_environ`, `__environ` and `environ`). A PE's data export is
    /// marked where a data symbol or an earlier export names its address, and
    /// an ELF data marker (`_DYNAMIC`, `_edata`, `__dso_handle`) where a data
    /// symbol, a debug-information global or an earlier marker names its
    /// address (`_end` on the first byte of another object). The flag states
    /// where the name stands among the address's names, not what uses it. From
    /// the table, the engine installs at most the first name (spelled as the
    /// `symbolnamechars` mode asks, and never a PE export or an ELF data
    /// marker), and only where
    /// nothing holds the address already, such as a function, a
    /// debug-information global or a detected string; it installs no later
    /// one. A lookup ([`ConsoleProgram::lookup_data_alias`]) still resolves a
    /// later name that another source gives the address too: each data name a
    /// Mach-O or PE image exports, and a name an analysis gives the object.
    pub loader_alias: bool,
}

impl FunctionSymbolRecord {
    /// The source's own spelling of [`Self::name`], where the origin is known.
    pub fn raw_name(&self) -> Option<&str> {
        self.origin.as_ref().map(|origin| origin.raw_name(&self.name))
    }

    /// The demangler's full form of [`Self::raw_name`], or the raw name itself
    /// where it demangles nothing.
    pub fn full_name(&self) -> Option<String> {
        self.raw_name().map(kuna_analysis::kuna_namesource::full_name)
    }

    /// The entry, the name and its spelling (the name where no origin states
    /// one): what tells one record from another.
    fn spelling_key(&self) -> (u64, &str, &str) {
        (self.addr, &self.name, self.raw_name().unwrap_or(&self.name))
    }
}

impl DataSymbolRecord {
    /// The source's own spelling of [`Self::name`].
    pub fn raw_name(&self) -> &str {
        self.origin.raw_name(&self.name)
    }

    /// The demangler's full form of [`Self::raw_name`], or the raw name itself
    /// where it demangles nothing.
    pub fn full_name(&self) -> String {
        kuna_analysis::kuna_namesource::full_name(self.raw_name())
    }

    /// The address, the name and its spelling: what tells one record from
    /// another.
    fn spelling_key(&self) -> (u64, &str, &str) {
        (self.addr, &self.name, self.raw_name())
    }
}

/// (kuna) The symbols an object image's loader read, kept as it states them;
/// its function symbols' records are in the symbol stream.
#[derive(Debug, Default)]
struct LoaderRecords {
    aliases: Vec<kuna_analysis::loadimage_object::LoaderSymbol>,
    data: Vec<kuna_analysis::loadimage_object::LoaderSymbol>,
    data_spellings: Vec<kuna_analysis::loadimage_object::LoaderSymbol>,
    data_exports: Vec<(kuna_analysis::loadimage_object::LoaderSymbol, bool)>,
    data_markers: Vec<(kuna_analysis::loadimage_object::LoaderSymbol, bool)>,
    import_slots: Vec<kuna_analysis::loadimage_object::ImportSlotRecord>,
    segments: Vec<kuna_analysis::loadimage_object::SegmentRecord>,
}

fn code_offset_in_target_units(value: u64, word_size: u64) -> u64 {
    value / word_size
}

fn code_end_in_target_units(value: u64, word_size: u64) -> u64 {
    value / word_size + u64::from(value % word_size != 0)
}

impl ConsoleProgram {
    pub fn callwide_changed(&mut self) {
        self.callwide.changed();
        self.arch_mut().kuna_callwide.clear();
    }

    pub fn callwide_unavailable(&mut self, reason: &'static str) {
        self.callwide.unavailable(reason);
        self.arch_mut().kuna_callwide.clear();
    }

    /// Borrow the `Architecture` god object (C++ `dcp->conf`, viewed as the base).
    pub fn arch(&self) -> &Architecture {
        self.arch
            .base()
            .expect("ConsoleProgram: Architecture base present after bootstrap")
    }

    /// Mutably borrow the `Architecture` god object.
    pub fn arch_mut(&mut self) -> &mut Architecture {
        self.arch
            .base_mut()
            .expect("ConsoleProgram: Architecture base present after bootstrap")
    }

    /// The marshaling id registry (for `ElementId::find`).
    pub fn registry(&self) -> &IdRegistry {
        &self.registry
    }

    /// The number of function symbols collected for the `readLoaderSymbols`
    /// hook.
    pub fn num_symbols(&self) -> usize {
        self.symbols.len() + self.anonymous_entries.len()
    }

    /// C++ `conf->getDescription()` — the load-success description line.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The `$a`/`$t` mapping symbols strictly inside the `len` bytes at `addr`.
    pub(crate) fn mode_symbols_within(&self, addr: u64, len: u64) -> &[u64] {
        let from = self.mode_symbols.partition_point(|&at| at <= addr);
        let to = from + self.mode_symbols[from..].partition_point(|&at| at - addr < len);
        &self.mode_symbols[from..to]
    }

    pub fn image_metadata(&self) -> Option<&ProgramImageMetadata> {
        self.image_metadata.as_ref()
    }

    /// An image with an entry point but no object sections or relocation base.
    pub(crate) fn record_image_entry(&mut self, entry: u64) {
        self.image_metadata = Some(ProgramImageMetadata {
            entry: Some(entry), sections: Vec::new(), image_base: None,
        });
    }

    /// Whether loading selected an entry from a Mach-O kernel collection.
    pub fn selected_fileset_entry(&self) -> bool {
        self.selected_fileset_entry
    }

    /// The loader's header-tolerance notes for this image (a section table it
    /// dropped, a DOS magic it repaired, a data-directory count it clamped), in
    /// the order they were applied. Empty for a well-formed image.
    pub fn load_notes(&self) -> &[String] {
        &self.load_notes
    }

    /// (kuna) Whether the import whose stub or slot is at `addr` is one the ELF file
    /// ties to no library that the built-in signatures describe, so that its name
    /// alone states nothing.
    pub fn is_unproven_import(&self, addr: u64) -> bool {
        self.elf_functions.unproven_imports.contains(&addr)
    }

    /// What became of each configured `.fid` database (see
    /// `kuna_analysis::fid::kuna_fidapply`).
    pub fn fid_databases(&self) -> &[kuna_analysis::fid::kuna_fidapply::FidDbReport] {
        &self.fid_databases
    }

    /// Request one read-only observation of the next accepted image Listing.
    pub fn request_rust_profiles(&mut self, request: RustProfileRequest) {
        self.rust_profile_apply = false;
        self.rust_profile_request = Some(request);
        self.rust_profile_report = Some(RustProfileReport::unavailable());
    }

    /// Offer caller-verified trusted banks through ordinary name arbitration, once per image.
    pub fn request_rust_signature_names(&mut self, request: RustProfileRequest) {
        self.request_rust_profiles(request);
        self.rust_profile_apply = true;
    }

    pub fn rust_profile_report(&self) -> Option<&RustProfileReport> {
        self.rust_profile_report.as_ref()
    }

    /// The loaded image's file name, as the loader reports it.
    pub fn image_path(&self) -> String {
        self.arch().translate().loader_rc().borrow().get_file_name().to_string()
    }

    /// (kuna) The image a whole-image walk reads
    /// ([`kuna_analysis::listing::xrefs::build_in`]) for a program loaded from
    /// a memory map: its regions, with the language's architecture and byte
    /// order. `None` for other programs (callers with an `object::File` pass it
    /// to the object entry points or wrap it in
    /// [`kuna_analysis::kuna_imageview::ObjectView`]).
    pub fn image_view(&self) -> Option<MappedView<'_>> {
        self.memory_map.as_ref().map(|bytes| self.view_of(bytes))
    }

    /// (kuna `protoorder`) A headerless image (`--raw-image`) as a whole-image
    /// walk reads it: each section the raw loader publishes, with the bytes the
    /// loader holds there (overlays included). Read it through
    /// [`Self::view_of`]. `None` for any other program, including a DOS `MZ`
    /// module and a memory map ([`Self::image_view`]).
    pub fn headerless_image(&self) -> Option<MappedBytes> {
        if self.container != ProgramContainer::Raw || self.mz_evidence.is_some() || self.memory_map.is_some() {
            return None;
        }
        let regions = self
            .sections()
            .into_iter()
            .map(|(vma, size, flags)| {
                let bytes = self.read_bytes(vma, usize::try_from(size).ok()?)?;
                Some(
                    kuna_sleigh::kuna_mappedimage::MappedRegion::bytes(vma, bytes)
                        .executable(flags & section_flags::CODE != 0)
                        .writable(flags & section_flags::READONLY == 0),
                )
            })
            .collect::<Option<Vec<_>>>()?;
        MappedBytes::new(regions).ok()
    }

    /// The [`MappedView`] of `bytes` at this program's architecture and byte order.
    pub fn view_of<'a>(&self, bytes: &'a MappedBytes) -> MappedView<'a> {
        MappedView::new(bytes, object_architecture(&self.arch().archid), !self.arch().translate().is_big_endian())
    }

    /// (kuna) Whether an Intel HEX file supplied the image. Other images can have a memory map too.
    pub fn is_intel_hex(&self) -> bool {
        self.intel_hex
    }

    /// The target's memories, excluding registers and internal spaces.
    pub fn memory_spaces(&self) -> impl Iterator<Item = &Rc<AddrSpace>> {
        let manage = self.arch().manage();
        (0..manage.num_spaces()).filter_map(|i| manage.get_space(i)).filter(|space| {
            space.get_type() == kuna_base::space::spacetype::IPTR_PROCESSOR
                && space.get_delay() != 0 && !space.is_other_space() && !space.is_overlay()
        })
    }

    /// Resolve a qualified address using the named memory's own address units.
    pub fn input_memory_address(&self, name: &str, address: u64) -> Result<Address, String> {
        let space = self.memory_spaces().find(|space| space.get_name() == name).ok_or_else(|| {
            let known: Vec<_> = self.memory_spaces().map(|s| s.get_name()).collect();
            format!("unknown memory space {name:?} (this target has: {})", known.join(", "))
        })?;
        let unit = if self.memory_map.is_some() { u64::from(space.get_word_size()) } else { 1 };
        let offset = address.checked_mul(unit).filter(|&offset| offset <= space.get_highest())
            .ok_or_else(|| format!("address 0x{address:x} is outside space {name}"))?;
        Ok(Address::new(Rc::clone(space), offset))
    }

    /// Scale a user-facing raw address to the engine's byte offset without
    /// interpreting any low bits as processor state.
    pub fn input_address_offset(&self, value: u64) -> KunaResult<u64> {
        let Some((word_size, _)) = self.raw_address_units else {
            return Ok(value);
        };
        value.checked_mul(word_size).ok_or_else(|| {
            KunaError::lowlevel(format!(
                "raw address 0x{value:x} overflows the target's {word_size}-byte code-space units"
            ))
        })
    }

    /// Convert a user-facing code pointer to the engine's byte offset.
    pub fn input_code_offset(&self, value: u64) -> KunaResult<u64> {
        let units = match self.raw_address_units {
            Some((_, true)) => value & !1,
            _ => value,
        };
        self.input_address_offset(units)
    }

    /// Finish normalization after the console address grammar has already
    /// converted address units to bytes. Raw ARM code pointers still carry a
    /// state bit that is not part of the mapped byte address.
    pub fn normalize_parsed_code_address(&self, address: Address) -> Address {
        let Some((_, true)) = self.raw_address_units else {
            return address;
        };
        let Some(space) = address.get_space() else {
            return address;
        };
        let in_default_space = self
            .arch()
            .manage()
            .get_default_code_space()
            .is_some_and(|default| Rc::ptr_eq(space, default));
        if in_default_space {
            Address::new(Rc::clone(space), address.get_offset() & !1)
        } else {
            address
        }
    }

    /// Convert an engine byte offset back to the address units accepted by the
    /// raw CLI. Object-backed programs already expose byte VMAs and are unchanged.
    pub fn output_code_offset(&self, value: u64) -> u64 {
        match self.raw_address_units {
            Some((word_size, _)) => code_offset_in_target_units(value, word_size),
            None => value,
        }
    }

    pub(crate) fn output_unit_bytes(&self, space: &AddrSpace) -> u64 {
        self.raw_address_units.map_or(1, |_| u64::from(space.get_word_size()))
    }

    /// Convert an engine address to its own space's target units for raw input.
    pub fn output_address_offset(&self, address: &Address) -> u64 {
        let value = address.get_offset();
        address.get_space().map_or(value, |space| value / self.output_unit_bytes(space))
    }

    /// Convert an exclusive engine byte end to target address units, rounding
    /// up when the final code unit is only partially present.
    pub fn output_code_end_offset(&self, value: u64) -> u64 {
        match self.raw_address_units {
            Some((word_size, _)) => code_end_in_target_units(value, word_size),
            None => value,
        }
    }

    /// How many bytes one target address unit is: the code space's word size on
    /// a raw image, else 1.
    pub fn code_unit_bytes(&self) -> u64 {
        self.raw_address_units.map_or(1, |(word_size, _)| word_size)
    }

    /// Resolve a function entry address by symbol name (the `queryFunction`
    /// hook): scan the binaryimage symbols read at load.  `None` if no symbol of
    /// that name exists.
    pub fn lookup_symbol(&self, name: &str) -> Option<Address> {
        let _load = self.arch().load_scope();
        // (kuna `symbolnamebound`) `self.symbols` carries the bounded spelling,
        // so bound the query too: `load function <name>` must accept both the
        // binary's ORIGINAL name and the one the listing renders. Idempotent, and
        // a no-op for every real name.
        let name = &*kuna_decomp::kuna_symbolnamebound::bound_scope_path(name, "::");
        self.symbols.lookup(name).map(|s| s.addr.clone()).or_else(|| self.anonymous_address(name))
    }

    /// (kuna) Iterate every function symbol kuna knows for the loaded program as
    /// `(name, entry Address)` — the full callable-symbol inventory.
    ///
    /// After [`Self::commit_pending_analysis`] (`read symbols`) this covers both
    /// the loader's function symbols (`.symtab`/`.dynsym`/PLT stubs, read at load
    /// into `self.symbols`) and the analysis-tier discovered/renamed functions
    /// (committed via [`Self::register_symbol`]).  The addresses are engine
    /// code-space VMAs, which equal the ELF file virtual addresses for
    /// `ET_EXEC`/`ET_DYN`.  CRT/thunk/PLT filtering is intentionally left to the
    /// caller (the decbench backend's `should_skip_function`), matching the
    /// raw-backend convention — the engine reports every function it found.
    pub fn function_entries(&self) -> impl Iterator<Item = (&str, &Address)> {
        self.inventory_symbols().map(|s| (s.name.as_str(), &s.addr))
    }

    /// Generated anonymous names are all `sub_<hex>` and cannot be stdarg macros.
    pub(crate) fn stdarg_clash(&self) -> Option<&str> {
        self.symbols.stdarg_clash()
    }

    /// (kuna, issue #197) The **canonical** whole-binary function enumeration:
    /// exactly one [`FunctionEntry`] per function ENTRY, address-ordered, with
    /// every other name that entry carries kept as an alias.
    ///
    /// [`Self::function_entries`] is the raw symbol stream, in which one function
    /// can appear several times — [`Self::register_symbol`] retains by NAME, so
    /// two names at one address are two records.  Three producers feed that:
    ///
    /// 1. **A generic alias at the same address.** An analysis pass re-registers a
    ///    discovered entry under the engine placeholder `sub_<addr>` even though
    ///    the loader already named it, so `compute` and `sub_100b8` both sit at
    ///    `0x100b8`.  Likewise every FID/PDB/demangle *rename* leaves the old
    ///    placeholder behind in the symbol stream.
    /// 2. **The ARM Thumb `entry|1` twin.** An ARM/Thumb function's ELF symbol
    ///    stores the mode bit IN `st_value` (this repo's `arm_thumb_linked_le32`
    ///    fixture has `compute` at `st_value = 0x100b9`), so an unmasked consumer
    ///    reports a second entry one byte above the real one.  That twin is not
    ///    merely redundant: `0x100b9` is not an instruction boundary, so it
    ///    decompiles to a bogus empty `void sub_100b9(void)`.
    /// 3. **A second, genuinely different name for one function.** A debug-info
    ///    pass (DWARF/PDB/pclntab/objc) emits a name the linker symbol table does
    ///    not have, and it is registered beside the loader's: `macho_dwarf.o`
    ///    carries `_l0`+`first_byte` at `0x0` and `_main`+`main` at `0x40`, and a
    ///    decorated/undecorated PE pair takes the same path.  (The loader's own
    ///    funcsym stream cannot do this — it is address-deduped as it is read;
    ///    the names that dedup drops are appended as aliases only, see
    ///    `loader_aliases`, so they never change the reported name.)
    ///
    /// Producers 1 and 3 collapse by address; producer 2 needs the same Thumb-bit
    /// normalization [`crate::project::build_asm`] already applies to its labels
    /// (`vma & !1` on an ARM-family spec), which is also what the loader does when
    /// it turns an odd `st_value` into an even entry address.
    ///
    /// The retained `name` is the first in [`Self::sort_entry_names`]' order: a
    /// declaration, then any name but a placeholder, then one a source states
    /// before one the analysis makes up ([`made_up_name`]), then the most
    /// informative ([`entry_name_rank`]); `aliases` keeps the rest so a name-keyed lookup
    /// ([`Self::find_entry_by_name`], behind `--functions <alias>`) still
    /// resolves.  Nothing is lost — one function is simply reported, and
    /// decompiled, once.
    pub fn function_entries_canonical(&self) -> Vec<FunctionEntry> {
        self.function_entries_shared().as_ref().clone()
    }

    /// The canonical entries, rebuilt only after the symbols, declared names or
    /// declared extents changed. Assertion targets resolve names one at a time, so rebuilding the
    /// whole list per lookup made applying A assertions O(A x symbols).
    fn function_entries_shared(&self) -> Rc<Vec<FunctionEntry>> {
        let key = (self.symbols.revision, self.declared_revision);
        if let Some((symbols, declared, entries)) = self.canonical_entries.borrow().as_ref() {
            if (*symbols, *declared) == key {
                return Rc::clone(entries);
            }
        }
        let mut entries = self.build_function_entries_canonical();
        self.append_anonymous_entries(&mut entries);
        let entries = Rc::new(entries);
        *self.canonical_entries.borrow_mut() = Some((key.0, key.1, Rc::clone(&entries)));
        entries
    }

    /// Whether any symbol or loader alias is spelled exactly `name` (the
    /// spelling a name selector would match first). O(1) on the name index.
    pub(crate) fn has_symbol_spelled(&self, name: &str) -> bool {
        let _load = self.arch().load_scope();
        let name = &*kuna_decomp::kuna_symbolnamebound::bound_scope_path(name, "::");
        (self.symbols.lookup(name).is_some() || self.anonymous_address(name).is_some())
            || self.loader_aliases.values().any(|names| names.iter().any(|alias| alias == name))
    }

    fn build_function_entries_canonical(&self) -> Vec<FunctionEntry> {
        let normalize = |vma: u64| self.thumb_normalized(vma);

        // Group every name by normalized entry offset, keeping one Address per
        // group (rebuilt at the normalized offset, so an ARM twin reports the
        // real, even entry).
        let mut groups: BTreeMap<u64, (Address, Vec<&ProgramSymbol>)> = BTreeMap::new();
        for s in self.symbols.iter() {
            // A sentinel (spaceless) address cannot be normalized or rebuilt;
            // such a record is not a real entry, so skip it rather than guess.
            let Some(space) = s.addr.get_space() else { continue };
            let vma = normalize(s.addr.get_offset());
            let entry = groups
                .entry(vma)
                .or_insert_with(|| (Address::new(Rc::clone(space), vma), Vec::new()));
            if !entry.1.iter().any(|record| record.name == s.name) {
                entry.1.push(s);
            }
        }

        let mut entries: Vec<FunctionEntry> = groups
            .into_iter()
            .map(|(vma, (addr, mut records))| {
                self.sort_entry_names(vma, &mut records);
                let canonical = records.remove(0);
                let object_record = std::iter::once(canonical)
                    .chain(records.iter().copied())
                    .find(|record| record.object_location.is_some());
                let provenance = object_record
                    .map(|_| EntryProvenance::DefinedObject)
                    .unwrap_or_else(|| {
                        if canonical.provenance == EntryProvenance::UndefinedExternal
                            || records.iter().any(|record| {
                                record.provenance == EntryProvenance::UndefinedExternal
                            })
                        {
                            EntryProvenance::UndefinedExternal
                        } else {
                            EntryProvenance::Mapped
                        }
                    });
                let mut aliases: Vec<String> =
                    records.iter().map(|record| record.name.clone()).collect();
                self.push_loader_aliases(vma, &canonical.name, &mut aliases);
                FunctionEntry {
                    name: canonical.name.clone(),
                    addr,
                    aliases,
                    object_location: object_record
                        .and_then(|record| record.object_location.clone()),
                    binding: object_record
                        .and_then(|record| record.binding.clone())
                        .or_else(|| canonical.binding.clone()),
                    provenance,
                    size: 0,
                    origin: canonical.origin.clone(),
                    import: self.stub_imports.get(&vma).cloned(),
                }
            })
            .collect();
        // (kuna, `functions-json-size`) Measure each entry's extent in one pass.
        // The `BTreeMap` above already put the list in ascending address order,
        // which is what the clip needs; the section table is the loader's, so
        // this adds no decode to the cheap inventory call.
        crate::funcextent::assign_extents(
            &mut entries,
            &crate::funcextent::spans(&self.sections(), &self.segments()),
        );
        self.bound_entries_by_flow(&mut entries);
        // A caller-declared extent is an assertion, not a guess: it outranks the
        // clip everywhere the clip is reported (`declared_extents`).
        if self.has_declared_extents() {
            for entry in &mut entries {
                let declared = self.declared_extent(entry.addr.get_offset());
                if declared > 0 {
                    entry.size = declared as u64;
                }
            }
        }
        entries
    }

    /// Append the loader's alias names at `vma` that neither `name` nor `aliases`
    /// already spells.
    fn push_loader_aliases(&self, vma: u64, name: &str, aliases: &mut Vec<String>) {
        let Some(names) = self.loader_aliases.get(&vma) else { return };
        let mut known: std::collections::HashSet<&str> =
            aliases.iter().map(String::as_str).chain([name]).collect();
        let fresh: Vec<String> =
            names.iter().filter(|alias| known.insert(alias.as_str())).cloned().collect();
        aliases.extend(fresh);
    }

    /// (kuna, `functions-json-size`) The byte extent of an arbitrary address,
    /// for the single-target paths that synthesize a [`FunctionEntry`] the
    /// enumeration does not know (`--addr` on an undiscovered function).
    ///
    /// Same clip, same upper-bound meaning as the bulk pass — see
    /// [`crate::funcextent`].
    pub fn function_extent_at(&self, vma: u64) -> u64 {
        let entry = self.thumb_normalized(vma);
        let declared = self.declared_extent(entry);
        if declared > 0 {
            return declared as u64;
        }
        if !self.anonymous_entries.is_empty() {
            return self.bound_by_flow(entry, self.compact_extent_at(entry));
        }
        let entries = self.entry_offsets();
        let clip = crate::funcextent::extent_at(
            entry,
            &entries,
            &crate::funcextent::spans(&self.sections(), &self.segments()),
        );
        self.bound_by_flow(entry, clip)
    }

    /// (kuna #1288) The clip [`Self::function_extent_at`] reports for `vma`
    /// when the entry's flow ends before it, with the flow-bounded extent
    /// first: `(extent, clip)`. `None` when the flow did not shorten it.
    pub fn extent_cut_by_flow(&self, vma: u64) -> Option<(u64, u64)> {
        let entry = self.thumb_normalized(vma);
        if self.flow_ends.is_none() || self.declared_extent(entry) > 0 {
            return None;
        }
        let clip = if self.anonymous_entries.is_empty() {
            crate::funcextent::extent_at(
                entry,
                &self.entry_offsets(),
                &crate::funcextent::spans(&self.sections(), &self.segments()),
            )
        } else {
            self.compact_extent_at(entry)
        };
        let extent = self.bound_by_flow(entry, clip);
        (extent < clip).then_some((extent, clip))
    }

    /// (kuna #1288) The function in front of `vma` when `vma` lies past the end
    /// of that function's flow but short of the next function: the entry and
    /// where its flow ends. `None` everywhere else, and on every image that
    /// measured no flow ends.
    pub fn flow_ended_before(&self, vma: u64) -> Option<(FunctionEntry, u64)> {
        self.flow_ends.as_ref()?;
        let vma = self.thumb_normalized(vma);
        let starts = self.entry_offsets();
        let owner = starts[..starts.partition_point(|&start| start <= vma)].last().copied()?;
        let (extent, clip) = self.extent_cut_by_flow(owner)?;
        let end = owner + extent;
        if owner == vma || vma < end || vma >= owner + clip {
            return None;
        }
        Some((self.find_entry_at(owner)?, end))
    }

    /// [`Self::extent_cut_by_flow`] of every entry the flow shortened, entry
    /// VMA -> `(extent, clip)`, measured in one pass; empty on an image that
    /// measured no flow ends.
    pub fn extents_cut_by_flow(&self) -> BTreeMap<u64, (u64, u64)> {
        let Some(ends) = &self.flow_ends else { return BTreeMap::new() };
        if !self.anonymous_entries.is_empty() {
            return ends.keys().filter_map(|&entry| Some((entry, self.extent_cut_by_flow(entry)?))).collect();
        }
        let entries = self.entry_offsets();
        let spans = crate::funcextent::spans(&self.sections(), &self.segments());
        ends.keys()
            .filter(|&&entry| self.declared_extent(entry) == 0 && entries.binary_search(&entry).is_ok())
            .filter_map(|&entry| {
                let clip = crate::funcextent::extent_at(entry, &entries, &spans);
                let extent = crate::funcextent::bound_by_flow(entry, clip, Some(entry), ends);
                (extent < clip).then_some((entry, (extent, clip)))
            })
            .collect()
    }

    /// `clip` bounded by the measured flow ends (`flow_ends`), unchanged on an
    /// image that measured none.
    fn bound_by_flow(&self, vma: u64, clip: u64) -> u64 {
        let Some(ends) = &self.flow_ends else { return clip };
        let starts = self.entry_offsets();
        let owner = starts.partition_point(|&start| start <= vma).checked_sub(1).map(|i| starts[i]);
        crate::funcextent::bound_by_flow(vma, clip, owner, ends)
    }

    /// [`Self::bound_by_flow`] over an ascending entry list, each its own owner.
    pub(crate) fn bound_entries_by_flow(&self, entries: &mut [FunctionEntry]) {
        let Some(ends) = &self.flow_ends else { return };
        for entry in entries {
            let vma = entry.addr.get_offset();
            entry.size = crate::funcextent::bound_by_flow(vma, entry.size, Some(vma), ends);
        }
    }

    /// The canonical entries eligible for automatic whole-binary decompilation.
    ///
    /// Import pointer slots remain in the canonical inventory for call naming
    /// and generic address lookup, but pointer words are not function bodies.
    /// Loaders without section metadata retain the complete inventory.
    ///
    /// Two things disqualify an entry, and the second is not a section-flag
    /// question at all. The flag test asks whether the address is in CODE-bearing
    /// memory. That is the right question for a discovered entry and the wrong
    /// one for an import slot, because a PE is free to put its Import Address
    /// Table inside its code section — a packed image with one
    /// `CODE|EXECUTE|WRITE` section holding both the stub and the whole import
    /// directory passes the flag test at every slot, so 50 of a 56-entry
    /// inventory were pointer words that decompiled to a body dereferencing an
    /// uninitialized pointer. The loader knows which addresses those are
    /// ([`Self::import_slots`]) because it put the names there, so the slots are
    /// excluded on that knowledge instead.
    ///
    /// A CALLER-DECLARED entry is kept whatever either test says. The flag test
    /// is a guess about where code lives, and it is wrong exactly where an
    /// agent reaches for `--define-function`: a packer that marks its whole
    /// image data (every section `INITIALIZED_DATA|READ|WRITE`, none
    /// `MEM_EXECUTE`) leaves this list empty, so a declared function was
    /// enumerated by `kuna functions`, decompiled fine by `kuna decompile`, and
    /// then silently dropped from the whole-binary run.
    pub fn function_entries_executable(&self) -> Vec<FunctionEntry> {
        let sections = self.sections();
        self.function_entries_canonical()
            .into_iter()
            .filter(|entry| self.entry_is_executable(entry.addr.get_offset(), &sections))
            .collect()
    }

    /// Does `entries` hold anything [`Self::function_entries_executable`] would
    /// keep — i.e. is this inventory more than import pointer slots and data
    /// addresses?
    ///
    /// The emptiness question every whole-binary surface has to ask, answered
    /// over the inventory the caller already holds rather than by rebuilding it:
    /// the section table is walked once, and the canonical enumeration not at
    /// all. `kuna functions` needs it because an image can enumerate six import
    /// names and no bodies, which is a total discovery failure that a plain
    /// `is_empty()` reads as a healthy listing.
    pub fn any_executable_entry(&self, entries: &[FunctionEntry]) -> bool {
        let sections = self.sections();
        entries
            .iter()
            .any(|entry| self.entry_is_executable(entry.addr.get_offset(), &sections))
    }

    /// The per-entry half of [`Self::function_entries_executable`], with the
    /// section table hoisted out so a whole inventory costs one loader walk.
    fn entry_is_executable(&self, vma: u64, sections: &[(u64, u64, u32)]) -> bool {
        if !self.is_body_entry(vma) {
            return false;
        }
        if self.is_declared_entry(vma) {
            return true;
        }
        sections.is_empty()
            || sections.iter().any(|&(start, size, flags)| {
                flags & section_flags::CODE != 0 && vma >= start && vma - start < size
            })
    }

    /// Does `vma` fall inside an import pointer slot — a word the run-time
    /// loader fills with a resolved import address?
    ///
    /// The address half of the loader's import resolution
    /// (`ObjectLoadImage::import_slot_ranges`). Always false on the XML datatest
    /// path and for a raw image.
    pub fn is_import_slot(&self, vma: u64) -> bool {
        self.import_slots.contains(vma)
    }

    /// Whether `vma` may be treated as the start of a function body.
    ///
    /// An import slot remains a `FunctionSymbol` so calls through its address
    /// bind to the import name and prototype, but the word itself is not code.
    /// A caller declaration deliberately outranks the loader classification.
    pub fn is_body_entry(&self, vma: u64) -> bool {
        self.is_declared_entry(vma) || !self.is_import_slot(vma)
    }

    /// (kuna, issue #197) Resolve a canonical entry by ANY of its names — the
    /// reported `name` or any of its `aliases`.
    ///
    /// The name-keyed lookup behind `kuna decompile-all --functions <name>` (and
    /// the wasm `decompile <name>` command).  Collapsing the enumeration must not
    /// make a name that used to select a function stop working, so the filter
    /// searches the alias set too — this is what preserves the decbench
    /// name-narrowing the old `(name, offset)` dedup was keeping duplicate records
    /// for.
    ///
    /// `None` also when the name identifies several entries neither
    /// [`Self::lone_elf_definition`] nor [`Self::lone_executable_candidate`]
    /// settles: a caller that can only answer yes-or-no must not silently pick
    /// one of them. A caller that
    /// can report the ambiguity asks [`Self::resolve_entry`] instead, which
    /// names every candidate. The narrowing is shared with `resolve_entry` so
    /// that the two name lookups cannot answer one name at two addresses —
    /// `disassemble` and `read` reach a name through this one and fall through
    /// to the raw symbol table when it declines, which on a PE import pair is
    /// the pointer slot rather than the thunk `decompile` would have picked.
    pub fn find_entry_by_name(&self, want: &str) -> Option<FunctionEntry> {
        let _load = self.arch().load_scope();
        // (kuna `symbolnamebound`) The enumeration reports the bounded spelling,
        // so bound the query too -- a caller holding the binary's ORIGINAL name
        // must still resolve. Idempotent, so the bounded spelling resolves as
        // well, and a no-op for every real name.
        let want = &*kuna_decomp::kuna_symbolnamebound::bound_scope_path(want, "::");
        if self.symbols.lookup(want).is_none() {
            if let Some(addr) = self.anonymous_address(want) {
                return Some(self.entry_at_or_named(addr.get_offset()));
            }
        }
        let matches = self.entries_named(want);
        // On a miss, the (kuna, RE-need `string-owner-function-name`) placeholder
        // fallback [`Self::resolve_entry`] takes, so the two name lookups answer
        // one name the same way.
        self.one_named(matches, want)
    }

    fn one_named(&self, mut matches: Vec<FunctionEntry>, want: &str) -> Option<FunctionEntry> {
        match matches.len() {
            0 => self.entry_by_placeholder_name(want),
            1 => Some(matches.remove(0)),
            _ => {
                if let Some(entry) = self.lone_elf_definition(&matches) {
                    return Some(entry);
                }
                if self.keep_direct_candidates(&mut matches, want) {
                    return self.one_named(matches, want);
                }
                self.lone_executable_candidate(&matches)
            }
        }
    }

    /// The canonical entries spelled `want`, plus the entry at each loader alias
    /// spelled `want` whose address no canonical entry holds yet, so a lookup
    /// sees the same candidates whether or not discovery has named that address.
    fn entries_named(&self, want: &str) -> Vec<FunctionEntry> {
        let (entries, names) = self.entry_names();
        let mut found: Vec<FunctionEntry> =
            names.spelled(&entries, want).map(|at| entries[at].clone()).collect();
        for vma in names.aliased(&self.loader_aliases, want) {
            if !found.iter().any(|entry| entry.addr.get_offset() == vma) {
                found.push(self.entry_at_or_named(vma));
            }
        }
        found
    }

    /// The canonical entries with their name index, rebuilt with them.
    fn entry_names(&self) -> (Rc<Vec<FunctionEntry>>, Rc<EntryNames>) {
        let entries = self.function_entries_shared();
        if let Some((indexed, names)) = self.entry_names.borrow().as_ref() {
            if Rc::ptr_eq(indexed, &entries) {
                return (entries, Rc::clone(names));
            }
        }
        let names = Rc::new(EntryNames::new(&entries, &self.loader_aliases));
        *self.entry_names.borrow_mut() = Some((Rc::clone(&entries), Rc::clone(&names)));
        (entries, names)
    }

    /// Drop the candidates `want` reaches only through a loader alias, when any
    /// other candidate remains; `true` when something was dropped. A name that
    /// selected one function before those aliases existed keeps selecting it.
    fn keep_direct_candidates(&self, candidates: &mut Vec<FunctionEntry>, want: &str) -> bool {
        // Located public labels are peers, not aliases of lower priority.
        if self.located.is_some() {
            return false;
        }
        let before = candidates.len();
        if candidates.iter().any(|entry| !self.named_only_by_loader_alias(entry, want)) {
            candidates.retain(|entry| !self.named_only_by_loader_alias(entry, want));
        }
        candidates.len() < before
    }

    fn named_only_by_loader_alias(&self, entry: &FunctionEntry, want: &str) -> bool {
        let vma = entry.addr.get_offset();
        entry.name != want
            && self.loader_aliases.get(&vma).is_some_and(|names| names.iter().any(|n| n == want))
            && !self
                .symbols
                .slots_of(want)
                .any(|symbol| self.thumb_normalized(symbol.addr.get_offset()) == vma)
    }

    /// (kuna, issue #197) Resolve the canonical entry AT `vma`, tolerating an
    /// ARM/Thumb `entry|1` address.
    ///
    /// Backs `kuna decompile-all --addr 0xVMA` (and the wasm `decompile 0xADDR`
    /// command).  An ARM caller legitimately holds odd addresses — an ELF symbol
    /// value, a DWARF entry PC, or a benchmark case address all carry the Thumb
    /// mode bit — and decompiling literally there lands mid-instruction and
    /// yields an empty body.  Folding the bit reaches the real function.
    ///
    /// Deliberately conservative: it only ever returns an entry the enumeration
    /// already knows, so an address that is not a discovered function start is
    /// still `None` and the caller keeps decompiling exactly where it was asked.
    /// The cached inventory is address-ordered with one record per entry, so this
    /// is a binary search, not a copy of the list per address (issue #1978).
    pub fn find_entry_at(&self, vma: u64) -> Option<FunctionEntry> {
        let vma = if self.is_declared_entry(vma) { vma } else {
            self.function_address_aliases.get(&vma).copied().unwrap_or(vma)
        };
        let want = self.thumb_normalized(vma);
        if !self.anonymous_entries.is_empty() {
            return self.find_compact_entry_at(want);
        }
        let entries = self.function_entries_shared();
        entries
            .binary_search_by_key(&want, |e| e.addr.get_offset())
            .ok()
            .map(|at| entries[at].clone())
    }

    /// The address `selector` resolves to: a mapped numeric address with its
    /// Thumb bit folded, as [`Self::resolve_entry`] would answer it but without
    /// building the entry, and anything else through `resolve_entry`.
    pub fn selection_address(&self, selector: &EntrySelector) -> Option<u64> {
        if let EntrySelector::Numeric(vma) = selector {
            let vma = self.thumb_normalized(*vma);
            if self.vma_is_mapped(vma) {
                return Some(vma);
            }
        }
        self.resolve_entry(selector).ok().map(|entry| entry.addr.get_offset())
    }

    /// For each of `vmas`, the inventory entry whose extent holds it when it is
    /// not itself an entry: what a selection lands inside when discovery found
    /// no function starting there (`docs/cli.md`, `interior_to`). The inventory
    /// is enumerated once for the whole batch.
    pub fn entries_containing(&self, vmas: &[u64]) -> Vec<Option<FunctionEntry>> {
        if !self.anonymous_entries.is_empty() {
            return self.compact_entries_containing(vmas);
        }
        let entries = self.function_entries_shared();
        vmas.iter()
            .map(|&vma| {
                let want = self.thumb_normalized(vma);
                let below = entries.partition_point(|e| e.addr.get_offset() <= want);
                let owner = entries.get(below.checked_sub(1)?)?;
                let start = owner.addr.get_offset();
                (start < want && want - start < owner.size).then(|| owner.clone())
            })
            .collect()
    }

    /// Resolve a selector without guessing between object-file coordinates.
    ///
    /// Numeric resolution checks the mapped synthetic address space first. On
    /// a relocatable object only, an otherwise-unmapped value may then match a
    /// defined function's raw section offset; that compatibility form succeeds
    /// only when the match is unique.
    pub fn resolve_entry(
        &self,
        selector: &EntrySelector,
    ) -> Result<FunctionEntry, EntryLookupError> {
        let _load = self.arch().load_scope();
        match selector {
            EntrySelector::Name(want) => {
                // (kuna `symbolnamebound`) The enumeration reports the bounded
                // spelling, so bound the query too -- a caller holding the
                // binary's ORIGINAL name must still resolve. Idempotent, so the
                // bounded spelling resolves as well.
                let want = &*kuna_decomp::kuna_symbolnamebound::bound_scope_path(want, "::");
                if self.symbols.lookup(want).is_none() {
                    if let Some(addr) = self.anonymous_address(want) {
                        return Ok(self.entry_at_or_named(addr.get_offset()));
                    }
                }
                let mut candidates = self.entries_named(want);
                if candidates.is_empty() {
                    // (kuna, RE-need `string-owner-function-name`) Nothing carries
                    // that name, so read it as the placeholder it looks like: a
                    // `sub_<addr>` this build would mint at a mapped address denotes
                    // that address and nothing else.  Only on a MISS, so a binary
                    // that really does have a symbol spelled that way still wins.
                    if let Some(entry) = self.entry_by_placeholder_name(want) {
                        return Ok(entry);
                    }
                    // (kuna, issue #666) Then the platform-decorated spelling on a
                    // container that decorates: Mach-O stores `main` as `_main`, so
                    // the C spelling names the same function. Only on a MISS, so an
                    // image carrying both spellings answers the one it was asked.
                    if self.symbol_underscore_prefix && !want.starts_with('_') {
                        let decorated = format!("_{want}");
                        candidates = self.entries_named(&decorated);
                        self.keep_direct_candidates(&mut candidates, &decorated);
                    }
                    if candidates.is_empty() {
                        let entries = self.function_entries_shared();
                        return Err(EntryLookupError::NotFound {
                            selector: selector.display(),
                            suggestion: nearest_spelling(&entries, want),
                            named_entries: named_entry_count(&entries),
                            data: self.data_name(want),
                            decimal: parse_number(want).and_then(|vma| self.decimal_address_hint(vma)),
                        });
                    }
                }
                self.one_candidate(selector, candidates)
            }
            EntrySelector::SectionOffset { section, offset } => {
                let sections: Vec<&ObjectSectionLocation> = self
                    .object_sections
                    .iter()
                    .filter(|candidate| candidate.name == *section && *offset < candidate.size)
                    .collect();
                self.resolve_sections(selector, sections, *offset)
            }
            EntrySelector::SectionIndexOffset {
                section_index,
                offset,
            } => {
                let sections: Vec<&ObjectSectionLocation> = self
                    .object_sections
                    .iter()
                    .filter(|candidate| {
                        candidate.index == *section_index && *offset < candidate.size
                    })
                    .collect();
                self.resolve_sections(selector, sections, *offset)
            }
            EntrySelector::Numeric(raw) => {
                let raw = *raw;
                let vma = self.thumb_normalized(raw);
                if self.vma_is_mapped(vma) {
                    return Ok(self.entry_at_or_named(vma));
                }

                let raw_matches: Vec<FunctionEntry> = self
                    .function_entries_canonical()
                    .into_iter()
                    .filter(|entry| {
                        entry.provenance == EntryProvenance::DefinedObject
                            && entry
                                .object_location
                                .as_ref()
                                .is_some_and(|location| location.offset == vma)
                    })
                    .collect();
                if !raw_matches.is_empty() {
                    return self.one_candidate(selector, raw_matches);
                }

                // A genuine undefined symbol is intentionally unmapped but may
                // still be selected explicitly for its external declaration.
                if let Some(entry) = self.find_entry_at(vma) {
                    if entry.provenance == EntryProvenance::UndefinedExternal {
                        return Ok(entry);
                    }
                }
                Err(EntryLookupError::Unmapped {
                    selector: selector.display(),
                    relocatable: !self.object_sections.is_empty(),
                    rebased: self.rebased_vma(raw),
                    decimal: self.decimal_address_hint(raw),
                })
            }
        }
    }

    /// Resolve a selector specifically for an operation that will lift a body.
    ///
    /// Generic symbol resolution intentionally accepts import slots: their
    /// addresses are load-bearing call targets. Body selection adds the one
    /// semantic check that resolution alone cannot make.
    pub fn resolve_body_entry(
        &self,
        selector: &EntrySelector,
    ) -> Result<FunctionEntry, EntryLookupError> {
        let entry = self.resolve_entry(selector)?;
        if self.is_body_entry(entry.addr.get_offset()) {
            return Ok(entry);
        }
        Err(EntryLookupError::BodylessImport {
            selector: selector.display(),
            name: entry.name,
            address: entry.addr.get_offset(),
        })
    }

    /// Resolve an already-parsed machine address without discarding its address
    /// space. Numeric front-end selectors intentionally use the default code
    /// space and retain relocatable raw-offset compatibility; console address
    /// grammar can instead name processor and overlay spaces explicitly.
    pub fn resolve_address(&self, address: &Address) -> Result<FunctionEntry, EntryLookupError> {
        let mut selector = String::new();
        address
            .print_raw(&mut selector)
            .map_err(|_| EntryLookupError::NotFound {
                selector: format!("0x{:x}", address.get_offset()),
                suggestion: None,
                named_entries: 0,
                data: None,
                decimal: None,
            })?;
        let known = self.entry_at_exact_address(address);
        if self.entry_bytes_mapped(address) {
            return Ok(known.unwrap_or_else(|| {
                let (name, origin) = match self
                    .arch()
                    .symboltab
                    .function_display_name_across_scopes(address)
                {
                    Some(name) => {
                        let origin = self.known_name_origin(&name, address);
                        (name, origin)
                    }
                    None => {
                        let (name, origin) = self.name_without_symbol(address);
                        (name, Some(origin))
                    }
                };
                FunctionEntry {
                    name,
                    addr: address.clone(),
                    aliases: Vec::new(),
                    object_location: None,
                    provenance: EntryProvenance::Mapped,
                    binding: None,
                    size: self.function_extent_at(address.get_offset()),
                    origin,
                    import: self.stub_imports.get(&self.thumb_normalized(address.get_offset())).cloned(),
                }
            }));
        }
        if let Some(entry) = known {
            if entry.provenance == EntryProvenance::UndefinedExternal {
                return Ok(entry);
            }
        }
        Err(EntryLookupError::Unmapped {
            selector,
            relocatable: !self.object_sections.is_empty(),
            rebased: None,
            decimal: None,
        })
    }

    fn entry_at_exact_address(&self, address: &Address) -> Option<FunctionEntry> {
        let mut records: Vec<&ProgramSymbol> = self
            .symbols
            .iter()
            .filter(|record| record.addr == *address)
            .collect();
        if records.is_empty() {
            return None;
        }
        let vma = address.get_offset();
        self.sort_entry_names(vma, &mut records);
        let canonical = records.remove(0);
        let object_record = std::iter::once(canonical)
            .chain(records.iter().copied())
            .find(|record| record.object_location.is_some());
        let provenance = object_record
            .map(|_| EntryProvenance::DefinedObject)
            .unwrap_or_else(|| {
                if canonical.provenance == EntryProvenance::UndefinedExternal
                    || records.iter().any(|record| {
                        record.provenance == EntryProvenance::UndefinedExternal
                    })
                {
                    EntryProvenance::UndefinedExternal
                } else {
                    EntryProvenance::Mapped
                }
            });
        let mut aliases: Vec<String> = records.iter().map(|record| record.name.clone()).collect();
        self.push_loader_aliases(vma, &canonical.name, &mut aliases);
        Some(FunctionEntry {
            name: canonical.name.clone(),
            addr: address.clone(),
            aliases,
            object_location: object_record.and_then(|record| record.object_location.clone()),
            binding: object_record
                .and_then(|record| record.binding.clone())
                .or_else(|| canonical.binding.clone()),
            provenance,
            size: self.function_extent_at(address.get_offset()),
            origin: canonical.origin.clone(),
            import: self.stub_imports.get(&self.thumb_normalized(vma)).cloned(),
        })
    }

    fn resolve_sections(
        &self,
        selector: &EntrySelector,
        sections: Vec<&ObjectSectionLocation>,
        offset: u64,
    ) -> Result<FunctionEntry, EntryLookupError> {
        if sections.is_empty() {
            return Err(EntryLookupError::NotFound {
                selector: selector.display(),
                suggestion: None,
                named_entries: 0,
                data: None,
                decimal: None,
            });
        }
        let candidates = sections
            .into_iter()
            .map(|section| self.entry_at_or_named(section.vma.wrapping_add(offset)))
            .collect();
        self.one_candidate(selector, candidates)
    }

    fn one_candidate(
        &self,
        selector: &EntrySelector,
        mut candidates: Vec<FunctionEntry>,
    ) -> Result<FunctionEntry, EntryLookupError> {
        candidates.sort_by_key(|entry| entry.addr.get_offset());
        candidates.dedup_by_key(|entry| entry.addr.get_offset());
        if candidates.len() > 1 {
            if let EntrySelector::Name(want) = selector {
                if let Some(entry) = self.lone_elf_definition(&candidates) {
                    return Ok(entry);
                }
                if self.drop_thumb_stub_entries(&mut candidates) {
                    return self.one_candidate(selector, candidates);
                }
                let want = kuna_decomp::kuna_symbolnamebound::bound_scope_path(want, "::");
                if self.keep_direct_candidates(&mut candidates, &want) {
                    return self.one_candidate(selector, candidates);
                }
            }
            if let Some(entry) = self.lone_executable_candidate(&candidates) {
                return Ok(entry);
            }
        }
        match candidates.len() {
            0 => Err(EntryLookupError::NotFound {
                selector: selector.display(),
                suggestion: None,
                named_entries: 0,
                data: None,
                decimal: None,
            }),
            1 => Ok(candidates.remove(0)),
            _ => Err(EntryLookupError::Ambiguous {
                selector: selector.display(),
                candidates,
                relocatable: !self.object_sections.is_empty(),
            }),
        }
    }

    /// (kuna, RE-need `mach-o-import-data`) The one candidate that lives in
    /// executable memory, when a selector matches several and exactly one does.
    ///
    /// An import name is spelled twice in a dynamically linked image: once on
    /// the stub a direct call jumps to, and once on the pointer slot that stub
    /// reads. Both are entries — the slot's name is what makes an indirect call
    /// through it readable, and a slot with no stub twin (`__DATA,__got`,
    /// `__DATA,__nl_symbol_ptr`) is the only place its name appears at all — so
    /// neither can be dropped from the inventory. On a Mach-O they collide by
    /// name, and `kuna decompile <image> strcmp` answered `selector "strcmp" is
    /// ambiguous` for all nine imports of a 26-entry inventory, with only a raw
    /// `--addr` left to the caller. ELF already behaves the way this makes
    /// Mach-O behave, by naming only the PLT stub.
    ///
    /// Resolved at SELECTION time rather than by pruning the inventory, so it
    /// fires only where a twin actually exists and every lone slot row survives.
    /// Narrowing to EXACTLY one keeps a genuine collision an error: two
    /// same-named definitions in different code sections of a relocatable object
    /// are both executable, and picking either would be a guess.
    fn lone_executable_candidate(&self, candidates: &[FunctionEntry]) -> Option<FunctionEntry> {
        let sections = self.sections();
        let mut executable = candidates
            .iter()
            .filter(|entry| self.entry_is_executable(entry.addr.get_offset(), &sections));
        let only = executable.next()?;
        executable.next().is_none().then(|| only.clone())
    }

    /// Prefer one symbol-defined body only when every other candidate is a
    /// proven import stub. An analysis-generated name is not that proof.
    fn lone_elf_definition(&self, candidates: &[FunctionEntry]) -> Option<FunctionEntry> {
        let sections = self.sections();
        let mut definition = None;
        for entry in candidates {
            let addr = entry.addr.get_offset();
            if self.elf_functions.definitions.contains(&addr)
                && !self.elf_functions.imports.contains(&addr)
                && self.entry_is_executable(addr, &sections)
            {
                if definition.replace(entry).is_some() { return None; }
            } else if !self.elf_functions.imports.contains(&addr) {
                return None;
            }
        }
        definition.cloned()
    }

    /// Drop each candidate that is the Thumb entry of an ARM PLT stub which is
    /// a candidate too: one import, selected at its stub. Says whether any was
    /// dropped.
    fn drop_thumb_stub_entries(&self, candidates: &mut Vec<FunctionEntry>) -> bool {
        let present: BTreeSet<u64> = candidates.iter().map(|entry| entry.addr.get_offset()).collect();
        let before = candidates.len();
        candidates.retain(|entry| {
            self.elf_functions.stub_entries.get(&entry.addr.get_offset()).is_none_or(|stub| !present.contains(stub))
        });
        candidates.len() != before
    }

    /// (kuna, RE-need `string-owner-function-name`) The address an ENGINE-MINTED
    /// placeholder name spells, when this program would mint exactly that name
    /// there.
    ///
    /// kuna calls a function no symbol covers `sub_<addr>`, and the attribution
    /// surfaces mint one for an entry the canonical inventory does not hold at
    /// all: `kuna strings` names a literal's owner from the xref walk's own flow
    /// attribution (`strings.rs (owning_function)`), which reaches starts
    /// discovery never recorded. The printed name was then unusable as a
    /// selector — `kuna strings graphy` reported `sub_100a3be` as the owner of
    /// `"No error information"` while `kuna decompile graphy sub_100a3be`
    /// answered `no function matches` and only `--addr 0x100a3be` worked. A
    /// placeholder carries no information beyond the address, so reading it back
    /// as one loses nothing and closes that round trip.
    ///
    /// Decided by MINTING rather than by parsing: a candidate is accepted only
    /// when some naming style renders it as the requested name
    /// ([`minted_function_names`]), so a word-addressed space's scaling follows
    /// for free and a name no style would print is not resolved.
    ///
    /// (kuna, RE-need `changing-namestyle-invalidates-discovered`) EVERY style,
    /// not just the active one: `option namestyle` decides how a name is
    /// PRINTED, and a placeholder holds nothing but the address whichever
    /// vocabulary spelled it. Matching only the active style made the styles
    /// disjoint name spaces — `kuna functions` reports `sub_15dc` and ignores
    /// namestyle, so `kuna decompile BIN sub_15dc --option namestyle ghidra`
    /// answered `no function matches` for a function the same run decompiles
    /// under `func_0x000015dc`.
    fn placeholder_name_address(&self, name: &str) -> Option<u64> {
        let digits = name.rsplit_once('_')?.1;
        let digits = digits
            .strip_prefix("0x")
            .or_else(|| digits.strip_prefix("0X"))
            .unwrap_or(digits);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let spelled = u64::from_str_radix(digits, 16).ok()?;
        let space = self.arch().manage().get_default_code_space()?;
        let scaled = AddrSpace::address_to_byte(spelled, space.get_word_size());
        let mut candidates = vec![spelled];
        if scaled != spelled {
            candidates.push(scaled);
        }
        candidates.into_iter().find(|&vma| {
            minted_function_names(&Address::new(Rc::clone(space), vma)).iter().any(|m| m == name)
        })
    }

    /// The entry a placeholder name denotes, or `None` when the name is not one
    /// or the address it spells holds no mapped bytes.  The mapped test is the
    /// numeric selector's own ([`Self::resolve_entry`]), so a name resolved this
    /// way reaches exactly the function `--addr` on the same address reaches.
    fn entry_by_placeholder_name(&self, name: &str) -> Option<FunctionEntry> {
        let vma = self.placeholder_name_address(name)?;
        self.vma_is_mapped(vma).then(|| self.entry_at_or_named(vma))
    }

    fn entry_at_or_named(&self, vma: u64) -> FunctionEntry {
        if let Some(entry) = self.find_entry_at(vma) {
            return entry;
        }
        let code_space = self
            .arch()
            .manage()
            .get_default_code_space()
            .expect("default code space after bootstrap");
        let addr = Address::new(Rc::clone(code_space), vma);
        let object_location = self.object_location_at(vma);
        let (name, origin) = match self.function_named_at(vma) {
            Some(name) => {
                let origin = self.known_name_origin(&name, &addr);
                (name, origin)
            }
            None => {
                let (name, origin) = self.name_without_symbol(&addr);
                (name, Some(origin))
            }
        };
        let size = self.function_extent_at(vma);
        FunctionEntry {
            name,
            addr,
            aliases: Vec::new(),
            provenance: if object_location.is_some() {
                EntryProvenance::DefinedObject
            } else {
                EntryProvenance::Mapped
            },
            object_location,
            binding: None,
            size,
            origin,
            import: self.stub_imports.get(&self.thumb_normalized(vma)).cloned(),
        }
    }

    /// The name of a function at `addr` that has no function symbol and that
    /// the caller did not name: a located image's public label, else the
    /// placeholder.
    pub(crate) fn name_without_symbol(&self, addr: &Address) -> (String, NameOrigin) {
        match self.located_code_name(addr) {
            Some(name) => (name.to_string(), NameOrigin::new(NameSource::SymbolTable)),
            None => (self.arch().name_function(addr), NameOrigin::new(NameSource::Placeholder)),
        }
    }

    fn object_location_at(&self, vma: u64) -> Option<ObjectLocation> {
        self.object_sections.iter().find_map(|section| {
            (vma >= section.vma && vma - section.vma < section.size).then(|| ObjectLocation {
                section_index: section.index,
                section: section.name.clone(),
                offset: vma - section.vma,
            })
        })
    }

    /// (kuna, issue #1971) An unmapped address read as an offset from the image
    /// base: `(base, base + offset)` when that sum is mapped, so a caller who
    /// passed an RVA is told the address it meant.
    fn rebased_vma(&self, offset: u64) -> Option<(u64, u64)> {
        let base = self.image_metadata.as_ref()?.image_base.filter(|&base| base != 0)?;
        let vma = base.checked_add(offset)?;
        self.vma_is_mapped(self.thumb_normalized(vma)).then_some((base, vma))
    }

    pub(crate) fn vma_is_mapped(&self, vma: u64) -> bool {
        let sections = self.sections();
        if sections.is_empty() {
            return self.vma_bytes_mapped(vma);
        }
        sections
            .iter()
            .any(|&(start, size, _)| vma >= start && vma - start < size)
    }

    /// (kuna, issue #197) Fold the ARM/Thumb mode bit out of `vma`.
    ///
    /// On an ARM-family spec a Thumb function's recorded address carries the mode
    /// bit in bit 0 while the instructions live at the even VMA — the same test
    /// and mask [`crate::project::build_asm`] applies to its labels, and the
    /// console-tier counterpart of the analysis tier's `thumb_masked`.  A no-op on
    /// every other architecture, where an odd code address is genuine.
    fn thumb_normalized(&self, vma: u64) -> u64 {
        if self.description().starts_with("ARM") {
            vma & !1
        } else {
            vma
        }
    }

    /// (kuna) Every section of bytes the load image maps, as `(vma, size, flags)`
    /// triples — `flags` bits per [`kuna_sleigh::loadimage::section_flags`]
    /// (CODE/DATA/READONLY/UNALLOC/NOLOAD).
    ///
    /// Consumes the LoadImage section-iteration API
    /// (`openSectionInfo`/`getNextSection`/`closeSectionInfo`) in one shot, the
    /// same loop shape as `CodeDataAnalysis::runModel` (`codedata.rs`), reached
    /// through the engine's shared loader handle (`translate().loader_rc()`) —
    /// the loader the bootstrap handed to the engine via `set_loader`.
    /// Zero-size records are skipped (the `runModel` convention). Empty when the
    /// loader publishes no section info (e.g. the XML `<binaryimage>` corpus
    /// loader, which keeps the trait's default no-op iteration).
    pub fn sections(&self) -> Vec<(u64, u64, u32)> {
        let loader_rc = self.arch().translate().loader_rc();
        // The iteration methods are `&self` (C++ `const` with a `mutable`
        // cursor; interior mutability here), so a shared borrow suffices.
        let loader = loader_rc.borrow();
        let mut out = Vec::new();
        let mut secinfo = LoadImageSection::default();
        loader.open_section_info();
        loop {
            // getNextSection fills `secinfo` and returns whether ANOTHER record
            // follows — so the record is consumed BEFORE the loop-exit check
            // (the runModel shape). An empty section list leaves the default
            // record (size 0), which the skip below drops.
            let moresections = loader.get_next_section(&mut secinfo);
            if secinfo.size != 0 {
                out.push((secinfo.address.get_offset(), secinfo.size, secinfo.flags));
            }
            if !moresections {
                break;
            }
        }
        loader.close_section_info();
        out
    }

    /// (kuna, `zero-function-sizes-make`) The loadable segments as
    /// `(vma, size, flags)` triples — the coarser mapping unit under
    /// [`Self::sections`], with the same [`section_flags`] vocabulary (a
    /// segment's CODE bit is its execute permission).
    ///
    /// The answer for an image whose section table is absent or unusable, where
    /// `sections()` is empty and every section-keyed question loses its
    /// container. Empty for a loader that does not model segments (the XML
    /// `<binaryimage>` corpus loader, a relocatable object) — the trait method
    /// defaults to it.
    pub fn segments(&self) -> Vec<(u64, u64, u32)> {
        self.arch().translate().loader_rc().borrow().get_segments()
    }

    /// Decode an ARM code pointer in a private Thumb context until the query ends.
    pub fn with_thumb_pointer<R>(&self, vma: u64, run: impl FnOnce() -> R) -> KunaResult<R> {
        let space = Rc::clone(self.arch().manage().get_default_code_space()
            .ok_or_else(|| KunaError::lowlevel("no default code space"))?);
        let scope = self.arch().translate().context_scope()
            .ok_or_else(|| KunaError::lowlevel("translator does not support scoped context"))?;
        let address = Address::new(space, vma);
        self.arch().with_context_db_mut(|db| db.set_variable(b"TMode", &address, 1))?;
        let result = run();
        drop(scope);
        Ok(result)
    }

    /// Whether a numeric code pointer may carry the ARM32 Thumb bit.
    pub fn is_arm32(&self) -> bool {
        is_arm32_language(self.arch().get_description())
    }

    /// (kuna) Whether the load image can actually read bytes at `addr` — i.e.
    /// whether an entry there could have a body at all.
    ///
    /// A function entry does not imply mapped bytes. A relocatable object's
    /// **undefined externals** (`puts`, `CellClass::Cell_Coord`) are bound to
    /// synthetic addresses in an extern area above the laid-out sections
    /// ([`kuna_analysis::loader::reloc_object`]) so that a call to one renders by
    /// name; nothing is mapped there, and nothing ever will be, because the
    /// definition lives in a different translation unit. The same is true of a
    /// PE import pointer slot. Asking the lifter for such a function's body can
    /// only produce "Unable to load N bytes", so the callers that would have
    /// asked check here first and report the entry for what it is.
    ///
    /// Probes with a one-byte `load_fill` — the exact question, rather than a
    /// section-flag approximation of it, so an address that *is* mapped but sits
    /// outside any CODE section (packed code in `.data`, a hand-picked `--addr`)
    /// still decompiles as it does today.
    pub fn entry_bytes_mapped(&self, addr: &Address) -> bool {
        let loader_rc = self.arch().translate().loader_rc();
        let mut loader = loader_rc.borrow_mut();
        let mut probe = [0u8; 1];
        loader.load_fill(&mut probe, addr).is_ok()
    }

    /// [`Self::entry_bytes_mapped`] for a caller holding a bare code-space VMA.
    /// `false` when the program has no code space to resolve the VMA against.
    pub fn vma_bytes_mapped(&self, vma: u64) -> bool {
        let Some(space) = self.arch().manage().get_default_code_space() else {
            return false;
        };
        self.entry_bytes_mapped(&Address::new(Rc::clone(space), vma))
    }

    /// (kuna) Disassemble the single machine instruction at code-space VMA
    /// `vma`, returning `(length, mnemonic, body)` — the one-instruction form
    /// of the `disassemble` console command (`IfcPrintdisasm`), for a caller
    /// that walks a range itself (advance by `length` per step).
    ///
    /// This allocating convenience API is retained for callers decoding an
    /// occasional instruction. Whole-image walks should use
    /// [`Self::disassemble_at_into`] so the mnemonic and body allocations are
    /// retained between instructions.
    pub fn disassemble_at(&self, vma: u64) -> KunaResult<(int4, String, String)> {
        let mut mnem = String::new();
        let mut body = String::new();
        let length = self.disassemble_at_into(vma, &mut mnem, &mut body)?;
        Ok((length, mnem, body))
    }

    /// (kuna) Disassemble one instruction into caller-owned mnemonic and body
    /// buffers, retaining their allocations across calls.
    ///
    /// Both buffers are cleared before every decode, including failed decodes.
    /// An undecodable or unmapped address surfaces as the translator's `Err`
    /// (C++ `BadDataError`/`DataUnavailError`).
    pub fn disassemble_at_into(
        &self,
        vma: u64,
        mnem: &mut String,
        body: &mut String,
    ) -> KunaResult<int4> {
        mnem.clear();
        body.clear();
        let code_space = Rc::clone(
            self.arch()
                .manage()
                .get_default_code_space()
                .ok_or_else(|| KunaError::lowlevel("no default code space"))?,
        );
        let addr = Address::new(code_space, vma);
        self.arch().translate().print_assembly_into(&addr, mnem, body)
    }

    /// (kuna) Disassemble the instruction at code-space VMA `vma` with typed
    /// operand pieces: registers, constants and addresses (dereferenced fixed
    /// locations, flow targets and PC-relative values resolved to their
    /// target), each with its byte span in the body. Length, mnemonic and body
    /// match [`Self::disassemble_at`].
    ///
    /// Like [`Self::disassemble_at`], this decodes against the current context
    /// database: ARM32 callers relying on ELF `$t`/symbol Thumb markers should
    /// run [`Self::commit_pending_analysis`] first (or decode unannotated
    /// Thumb addresses under [`Self::with_thumb_pointer`]).
    pub fn disassemble_structured_at(&self, vma: u64) -> KunaResult<StructuredAssembly> {
        let code_space = Rc::clone(
            self.arch()
                .manage()
                .get_default_code_space()
                .ok_or_else(|| KunaError::lowlevel("no default code space"))?,
        );
        self.arch()
            .translate()
            .print_assembly_structured(&Address::new(code_space, vma))
    }

    /// Lift exactly one instruction, before decompiler passes or SSA construction.
    pub fn raw_pcode_at(&self, vma: u64) -> KunaResult<(int4, Vec<RawPcodeOp>)> {
        let space = Rc::clone(
            self.arch().manage().get_default_code_space()
                .ok_or_else(|| KunaError::lowlevel("no default code space"))?,
        );
        let mut emit = RawPcodeEmit::default();
        let len = self.arch().translate().one_instruction(&mut emit, &Address::new(space, vma))?;
        Ok((len, emit.0))
    }

    /// (kuna) The `kuna_wasm` per-function `kind` classification probe: lift
    /// the single instruction at code-space VMA `vma` to p-code (a one-shot
    /// [`PcodeEmit`](kuna_sleigh::translate::PcodeEmit) sink against the
    /// translator — the pcode analogue of [`Self::disassemble_at`]'s
    /// `AssemblyEmit` dance) and test it for the two **lone-jump** shapes a
    /// thunk/PLT-stub entry decompiles from:
    ///
    /// * `Some(Some(target))` — the p-code ends in an unconditional `BRANCH`
    ///   to a non-constant-space address (a real code-space target, not a
    ///   p-code-relative one — `flow.rs`'s constant-space-`in0` rule) and
    ///   contains no other flow op (`CALL`/`CBRANCH`/`RETURN`/...): a direct
    ///   lone jump; `target` is the destination offset.
    /// * `Some(None)` — the p-code ends in `BRANCHIND` with no other flow op
    ///   (address-computation ops like `LOAD`/`INT_ADD`/`COPY` before it are
    ///   fine): an indirect lone jump (the `jmp [GOT]` PLT shape).
    /// * `None` — anything else, including a decode error or an unmapped
    ///   address (conservative: the probe never panics).
    pub fn lone_jump_target(&self, vma: u64) -> Option<Option<u64>> {
        let code_space = Rc::clone(self.arch().manage().get_default_code_space()?);
        let addr = Address::new(code_space, vma);
        let mut emit = OneShotPcodeEmit::default();
        // Advisory probe: contain a decode `Err` AND any translator panic on
        // exotic bytes to `None` (the classification falls back to "func").
        let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.arch().translate().one_instruction(&mut emit, &addr)
        }));
        match decoded {
            Ok(Ok(_len)) => {}
            _ => return None,
        }
        let (last_opc, last_in0) = emit.ops.last()?;
        // Exactly ONE flow op, and it is the last op — anything richer (a
        // conditional, a call, a fall-through mid-branch) is not a lone jump.
        let flow_ops = emit
            .ops
            .iter()
            .filter(|(opc, _)| {
                matches!(
                    opc,
                    OpCode::CPUI_BRANCH
                        | OpCode::CPUI_CBRANCH
                        | OpCode::CPUI_BRANCHIND
                        | OpCode::CPUI_CALL
                        | OpCode::CPUI_CALLIND
                        | OpCode::CPUI_CALLOTHER
                        | OpCode::CPUI_RETURN
                )
            })
            .count();
        if flow_ops != 1 {
            return None;
        }
        match last_opc {
            OpCode::CPUI_BRANCH => {
                let in0 = last_in0.as_ref()?;
                let space = in0.space.as_ref()?;
                if space.get_type() == kuna_base::space::spacetype::IPTR_CONSTANT {
                    None // p-code-relative branch, not a code-space target
                } else {
                    Some(Some(in0.offset))
                }
            }
            OpCode::CPUI_BRANCHIND => Some(None),
            _ => None,
        }
    }

    /// How the instruction at `vma` passes control on, read from its own
    /// p-code: the strongest flow op it holds (return, then indirect jump,
    /// then jump, then conditional jump, then call) and the code addresses
    /// its direct jumps and calls name. A branch within the instruction's own
    /// p-code is not flow. `None` when it does not decode or does not flow.
    pub fn insn_flow(&self, vma: u64) -> Option<InsnFlow> {
        let code_space = Rc::clone(self.arch().manage().get_default_code_space()?);
        let addr = Address::new(code_space, vma);
        let mut emit = OneShotPcodeEmit::default();
        let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.arch().translate().one_instruction(&mut emit, &addr)
        }));
        if !matches!(decoded, Ok(Ok(_))) {
            return None;
        }
        let code_target = |in0: &Option<VarnodeData>| {
            let v = in0.as_ref()?;
            let space = v.space.as_ref()?;
            (space.get_type() != kuna_base::space::spacetype::IPTR_CONSTANT).then_some(v.offset)
        };
        let mut kind: Option<FlowKind> = None;
        let mut targets = Vec::new();
        for (opc, in0) in &emit.ops {
            let (k, target) = match opc {
                OpCode::CPUI_RETURN => (FlowKind::Return, None),
                OpCode::CPUI_BRANCHIND => (FlowKind::JumpInd, None),
                OpCode::CPUI_BRANCH => match code_target(in0) {
                    Some(t) => (FlowKind::Jump, Some(t)),
                    None => continue,
                },
                OpCode::CPUI_CBRANCH => match code_target(in0) {
                    Some(t) => (FlowKind::CondJump, Some(t)),
                    None => continue,
                },
                OpCode::CPUI_CALL => (FlowKind::Call, code_target(in0)),
                OpCode::CPUI_CALLIND => (FlowKind::CallInd, None),
                _ => continue,
            };
            targets.extend(target);
            kind = Some(kind.map_or(k, |old| old.min(k)));
        }
        kind.map(|kind| InsnFlow { kind, targets })
    }

    /// (kuna) Add the fixed addresses the instruction at `vma` names — the
    /// constant locations it reads and the constant addresses it branches or
    /// calls to — to `into`.
    ///
    /// The projection a listing needs to tell a literal-pool word from an
    /// instruction. A pool word is proved by the code around it (some
    /// instruction spells its address out and reads it) and disproved the same
    /// way (a branch names it as a label), so a caller walking a range
    /// accumulates both facts into one [`FixedRefs`] as it goes. What is
    /// harvested from the p-code is up to [`FixedRefSink`].
    ///
    /// Adds nothing (never an error, never a panic) for an address that does not
    /// decode or a program with no code space — this is advisory evidence, and a
    /// caller that gets none simply learns nothing.
    pub fn add_fixed_refs_at(&self, vma: u64, into: &mut FixedRefs) {
        let Some(code_space) = self.arch().manage().get_default_code_space().cloned() else {
            return;
        };
        let addr = Address::new(Rc::clone(&code_space), vma);
        // Only a read from the listed space can identify a literal pool in it.
        let mut sink = FixedRefSink::new(into, &code_space);
        // Advisory probe: contain a decode `Err` AND any translator panic on
        // exotic bytes to "no evidence", exactly as `lone_jump_target` does.
        let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.arch().translate().one_instruction(&mut sink, &addr)
        }));
        match decoded {
            Ok(Ok(len)) => sink.finish(vma.wrapping_add(len as u64)),
            _ => sink.discard(),
        }
    }

    /// This allocating convenience API is retained for occasional reads.
    /// Whole-image walks should use [`Self::read_bytes_into`] so the byte-buffer
    /// allocation is retained between reads.
    pub fn read_bytes(&self, vma: u64, size: usize) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        self.read_bytes_into(vma, size, &mut bytes).then_some(bytes)
    }

    /// Read bytes at an address while preserving its address-space identity.
    pub fn read_bytes_at(&self, address: &Address, size: usize) -> Option<Vec<u8>> {
        if size > i32::MAX as usize {
            return None;
        }
        // Only the flat raw loader answers the same offset in any space.
        // A memory map checks the exact space handle on every read.
        if self.raw_address_units.is_some() && self.memory_map.is_none() {
            let code_space = self.arch().manage().get_default_code_space()?;
            if !address.get_space().is_some_and(|space| Rc::ptr_eq(space, code_space)) {
                return None;
            }
        }
        let mut bytes = Vec::new();
        self.read_bytes_into_at(address, size, &mut bytes).then_some(bytes)
    }

    /// (kuna) Whether the image is a memory map with a memory apart from the code.
    pub(crate) fn maps_separate_memory(&self) -> bool {
        self.mapped_spaces.len() > 1
    }

    /// (kuna) Whether the image is a memory map with regions in `space`.
    pub(crate) fn maps_space(&self, space: &AddrSpace) -> bool {
        self.mapped_spaces.iter().any(|(index, _)| *index == space.get_index())
    }

    /// (kuna) The `size` bytes at `address` as runs of bytes the image holds and
    /// runs it does not, in address order. Only a memory map is divided; another
    /// image holds all of them or, as far as this says, none. With `backed`, a
    /// zero-filled region holds nothing: its zeros stand for bytes no file has.
    pub fn byte_runs(&self, address: &Address, size: usize, backed: bool) -> Vec<ByteRun> {
        let map = address.get_space().and_then(|space| {
            self.mapped_spaces.iter().find(|(index, _)| *index == space.get_index())
        });
        let whole = |bytes| vec![ByteRun { start: 0, size, bytes }];
        let Some((_, map)) = map else { return whole(self.read_bytes_at(address, size)) };
        let first = address.get_offset();
        let end = first.saturating_add(size as u64);
        let mut held: Vec<(u64, u64)> = Vec::new();
        for region in map.regions().iter().filter(|region| !backed || region.as_bytes().is_some()) {
            let (from, to) = (region.address().max(first), region.address().saturating_add(region.size()).min(end));
            match held.last_mut() {
                _ if from >= to => {}
                Some(last) if last.1 == from => last.1 = to,
                _ => held.push((from, to)),
            }
        }
        let mut runs = Vec::new();
        let mut at = first;
        for (from, to) in held.into_iter().chain([(end, end)]) {
            if from > at {
                runs.push(ByteRun { start: (at - first) as usize, size: (from - at) as usize, bytes: None });
            }
            if to > from {
                let base = Address::new(Rc::clone(address.get_space().expect("a mapped space")), from);
                let size = (to - from) as usize;
                runs.push(ByteRun { start: (from - first) as usize, size, bytes: self.read_bytes_at(&base, size) });
            }
            at = to;
        }
        runs
    }

    /// (kuna) Read `size` raw image bytes at code-space VMA `vma` into a
    /// caller-owned buffer, retaining its allocation across calls.
    ///
    /// Returns `false` and leaves `bytes` empty when the range is not backed by
    /// the image (e.g. `.bss`, an unmapped address, or a `size` beyond the C++
    /// `int4` read contract).
    pub fn read_bytes_into(&self, vma: u64, size: usize, bytes: &mut Vec<u8>) -> bool {
        bytes.clear();
        if size > i32::MAX as usize {
            return false;
        }
        let Some(code_space) = self.arch().manage().get_default_code_space().cloned() else {
            return false;
        };
        self.read_bytes_into_at(&Address::new(code_space, vma), size, bytes)
    }

    fn read_bytes_into_at(&self, addr: &Address, size: usize, bytes: &mut Vec<u8>) -> bool {
        let loader_rc = self.arch().translate().loader_rc();
        let mut loader = loader_rc.borrow_mut();
        // Mapped CODE permits decoder lookahead past a region. That padding
        // is not program data and must not appear in explicit byte reads.
        if self.memory_map.is_some() && loader.mapped_bytes(addr, size as u32) == Some(false) {
            return false;
        }
        bytes.resize(size, 0);
        let loaded = loader.load_fill(bytes, addr).is_ok();
        if !loaded {
            bytes.clear();
        }
        loaded
    }

    /// Named data in the image's address space as `(name, vma, type_size)`.
    /// A flat VMA in a listing or xref cannot identify a second address
    /// space. Use [`Self::global_data_symbol_addresses`] for both spaces.
    ///
    /// FunctionSymbols live in the SAME per-space rangemap (`add_function` maps
    /// them at their entry address) and the specs tuple's `uint4` is the
    /// varnode `flags` word — which does NOT distinguish them (functions carry
    /// `namelock|typelock`, but so can data) — so functions are excluded by
    /// their datatype instead: a FunctionSymbol's type is exactly the
    /// TYPE_CODE base, and every `metatype == TYPE_CODE` spec is dropped.
    /// This also drops the deliberately code-typed untyped Data placeholders
    /// some gated analysis passes install (size-1, no real extent — useless as
    /// data labels); typed data (DWARF `undefined<N>` globals, `char[N]`
    /// string symbols) is kept. `type_size` is the mapped datatype's byte size.
    /// Sorted by VMA.
    pub fn global_data_symbols(&self) -> Vec<(String, u64, i64)> {
        let mut out: Vec<(String, u64, i64)> = self
            .global_data_symbol_specs()
            .into_iter()
            .map(|(name, ct, address)| (name, address.get_offset(), i64::from(ct.get_size())))
            .collect();
        out.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
        out
    }

    /// (kuna) Every function name the program registered, at every entry, and
    /// each other name and spelling the loader read for the function there,
    /// each with what states it and its spelling there. Sorted by entry, then
    /// name, then spelling; one record per spelling at an entry, so each
    /// instance of a generic function that identical-code folding put at one
    /// entry keeps its own, though the loader names them alike. A registered
    /// name and a loader name spelled alike are one record, the registered one.
    pub fn function_symbol_records(&self) -> Vec<FunctionSymbolRecord> {
        let mut out: Vec<FunctionSymbolRecord> = self
            .inventory_symbols()
            .filter(|s| s.addr.get_space().is_some())
            .map(|s| FunctionSymbolRecord {
                name: s.name.clone(),
                addr: self.thumb_normalized(s.addr.get_offset()),
                origin: s.origin.clone(),
                binding: s.binding.clone(),
                loader_alias: false,
            })
            .collect();
        for alias in &self.loader_records.aliases {
            let name = kuna_decomp::kuna_symbolnamebound::bound_scope_path(&alias.name, "::").into_owned();
            out.push(FunctionSymbolRecord {
                addr: self.thumb_normalized(alias.addr),
                origin: Some(alias.origin.clone().rewritten(&alias.name, &name)),
                name,
                binding: alias.binding.map(str::to_string),
                loader_alias: true,
            });
        }
        // Registered first among records alike in entry, name and spelling, so
        // the dedup keeps the registered one; the kept records differ in that
        // key, so their order is total.
        out.sort_by(|a, b| (a.spelling_key(), a.loader_alias).cmp(&(b.spelling_key(), b.loader_alias)));
        out.dedup_by(|later, kept| later.spelling_key() == kept.spelling_key());
        out
    }

    /// (kuna) Every name of every named data object: the loader's data
    /// symbols, named as the loader names them, each named PE data export no
    /// data symbol spells (with no size and no binding, which the export table
    /// states neither of; the engine installs none of them), each data marker
    /// of an ELF image (a symbol of no type, or a data object of no size, in a
    /// section that holds no code, with the size the table states, if any; the
    /// engine installs none of them either), and each data
    /// name the analysis installed from a name fact (debug information, runtime
    /// metadata, or a label it composes), each with what states it. One record
    /// per spelling at an address, each with its own size and binding. From
    /// the symbol table the engine installs at most one name per address, the
    /// first the table gives there, and [`DataSymbolRecord::loader_alias`]
    /// marks each later name the table gives the object. Sorted by address,
    /// then name, then spelling; a name the loader and an analysis both give
    /// at one address is listed once, as the loader states it.
    pub fn data_symbol_records(&self) -> Vec<DataSymbolRecord> {
        let loader = |s: &kuna_analysis::loadimage_object::LoaderSymbol, loader_alias| DataSymbolRecord {
            addr: s.addr,
            name: s.name.clone(),
            size: (s.size > 0).then_some(s.size),
            origin: s.origin.clone(),
            binding: s.binding.map(str::to_string),
            loader_alias,
        };
        // Debug information describes the object at its address, so a marker
        // there is a later name, or, spelled alike, that object's own.
        let described: std::collections::BTreeMap<u64, &str> =
            self.analysis_data_names.iter().filter(|r| r.size.is_some()).map(|r| (r.addr, r.name.as_str())).collect();
        let markers = self.loader_records.data_markers.iter()
            .filter(|(s, _)| described.get(&s.addr) != Some(&s.name.as_str()));
        let mut out: Vec<DataSymbolRecord> = self.loader_records.data.iter().map(|s| loader(s, false))
            .chain(self.loader_records.data_spellings.iter().map(|s| loader(s, true)))
            .chain(self.loader_records.data_exports.iter().map(|(s, later)| loader(s, *later)))
            .chain(markers.map(|(s, later)| loader(s, *later || described.contains_key(&s.addr))))
            .collect();
        let analysis: Vec<DataSymbolRecord> = {
            let mut stated: std::collections::BTreeSet<(u64, &str)> =
                out.iter().map(|r| (r.addr, r.name.as_str())).collect();
            self.analysis_data_names.iter().filter(|r| stated.insert((r.addr, r.name.as_str()))).cloned().collect()
        };
        out.extend(analysis);
        // An unmarked record sorts before a marked one alike in address, name
        // and spelling, so the dedup keeps the unmarked; the kept records
        // differ in that key, so their order is total.
        out.sort_by(|a, b| (a.spelling_key(), a.loader_alias).cmp(&(b.spelling_key(), b.loader_alias)));
        out.dedup_by(|later, kept| later.spelling_key() == kept.spelling_key());
        out
    }

    /// (kuna) Every import slot the loader found, with the import it names
    /// the slot for ([`kuna_analysis::loadimage_object::ObjectLoadImage::import_slot_records`]).
    pub fn import_slot_records(&self) -> &[kuna_analysis::loadimage_object::ImportSlotRecord] {
        &self.loader_records.import_slots
    }

    /// (kuna) The object loader's load segments, each with the read, write
    /// and execute its format states
    /// ([`kuna_analysis::loadimage_object::ObjectLoadImage::segment_records`]);
    /// [`Self::segments`] keeps only execute and write. Empty for a program
    /// another loader built, and for an ELF or COFF relocatable object.
    pub fn segment_records(&self) -> &[kuna_analysis::loadimage_object::SegmentRecord] {
        &self.loader_records.segments
    }

    /// Resolve an imported data object's original spelling after identifier folding.
    /// A name the caller stated for an address resolves to it as well.
    pub fn lookup_data_alias(&self, name: &str) -> Option<u64> {
        let stated = || self.arch().stated_data_names.iter().find(|(_, given)| given.name == name).map(|(&vma, _)| vma);
        self.data_name_aliases.get(name).copied().or_else(stated)
    }

    /// Whether the image or an analysis gives `name` to data elsewhere than at `vma`.
    pub(crate) fn names_other_data(&self, name: &str, vma: u64) -> bool {
        self.data_name_aliases.get(name).is_some_and(|&named| named != vma)
    }

    /// The data object `name` labels, for a name that selects no function: a
    /// loader data symbol or data export, or a debug-info global
    /// ([`Self::lookup_data_alias`]), with the section holding it.
    fn data_name(&self, name: &str) -> Option<DataName> {
        let address = self.lookup_data_alias(name)?;
        let section = self.image_metadata.as_ref().and_then(|meta| {
            meta.sections
                .iter()
                .find(|s| address >= s.vma && address - s.vma < s.size)
                .map(|s| s.name.clone())
        });
        Some(DataName { address, section })
    }

    /// (kuna) Move each loader data symbol installed under a namespaced
    /// demangled name (`ns::counter`) to the global scope under its
    /// symbol-table spelling (`_ZN2ns7counterE`), for a C translation unit
    /// (`decompile-project`), which can declare only that spelling. Lookups
    /// resolve both spellings either way. Runs once per program.
    pub fn use_linkage_data_names(&mut self) {
        let spellings = std::mem::take(&mut self.loader_data_spellings);
        let db = &mut self.arch_mut().symboltab;
        let Some(global) = db.get_global_scope() else { return };
        for (vma, name, raw) in spellings {
            if !name.contains("::") || !db.find_by_name(global, &raw).is_empty() {
                continue;
            }
            let (Some(scope), base) = db.resolve_scope_from_symbol_name(&name, "::", None) else { continue };
            let found = db.find_by_name(scope, &base).into_iter().find_map(|sid| {
                let [entry] = db.symbol(sid).mapentry.as_slice() else { return None };
                (db.entry(scope, *entry).addr.get_offset() == vma).then_some(sid)
            });
            if let Some(sid) = found {
                // A symbol that cannot move keeps its namespaced name.
                let _ = crate::kuna_dataname::respell(db, sid, global, &raw);
            }
        }
    }

    /// Global data symbols in the default code space, which holds the image's
    /// data and a `data` declaration that names no space, and in every memory
    /// apart from it. Each keeps its address space.
    pub fn global_data_symbol_addresses(&self) -> Vec<(String, Address, i64)> {
        let manage = self.arch().manage();
        let mut out: Vec<(String, Address, i64)> = manage
            .get_default_code_space()
            .into_iter()
            .chain(kuna_decomp::kuna_dataspace::separate(manage))
            .flat_map(|space| self.data_symbol_specs_in(space.get_index() as usize))
            .map(|(name, ct, addr)| (name, addr, i64::from(ct.get_size())))
            .collect();
        out.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
        out
    }

    /// Non-code symbols in the space read by [`Self::read_bytes`], including
    /// namespaces below the global scope. A namespaced name carries its path
    /// (`ns::counter`), as printed C and lookups spell it.
    pub fn global_data_symbol_specs(&self) -> Vec<(String, Rc<kuna_decomp::dtype::Datatype>, Address)> {
        let Some(image) = self.arch().manage().get_default_code_space() else {
            return Vec::new();
        };
        self.data_symbol_specs_in(image.get_index() as usize)
    }

    /// The global-scope data symbols of the space at `space_index` whose type is
    /// stated rather than recovered.
    pub(crate) fn locked_data_symbols_in(
        &self,
        space_index: usize,
    ) -> Vec<(String, Rc<kuna_decomp::dtype::Datatype>, Address)> {
        use kuna_decomp::dtype::type_metatype::TYPE_CODE;
        let db = &self.arch().symboltab;
        let Some(global) = db.get_global_scope() else { return Vec::new() };
        db.scope_space_symbol_specs(global, space_index)
            .into_iter()
            .filter(|(_, ty, _, flags)| {
                flags & kuna_decomp::varnode::varnode_flags::typelock != 0 && ty.get_metatype() != TYPE_CODE
            })
            .map(|(name, ty, address, _)| (name, ty, address))
            .collect()
    }

    /// [`Self::global_data_symbol_specs`] for the space at `space_index`.
    pub fn data_symbol_specs_in(
        &self,
        space_index: usize,
    ) -> Vec<(String, Rc<kuna_decomp::dtype::Datatype>, Address)> {
        use kuna_decomp::dtype::type_metatype;
        let db = &self.arch().symboltab;
        let Some(global) = db.get_global_scope() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut scopes = vec![global];
        while let Some(scope) = scopes.pop() {
            let path = db.get_full_name(scope);
            for (name, ct, addr, _) in db.scope_space_symbol_specs(scope, space_index) {
                if ct.get_metatype() == type_metatype::TYPE_CODE {
                    continue;
                }
                let name = if path.is_empty() { name } else { format!("{path}::{name}") };
                out.push((name, ct, addr));
            }
            scopes.extend(db.scope(scope).children.values().copied().filter(|&child| !db.scope(child).is_functional));
        }
        out
    }

    /// (kuna) Is a (possibly `::`-scoped) symbol of full name `full_name` present in
    /// the engine symbol table? Resolves the namespace path (`Box::vftable` → scope
    /// `Box`, basename `vftable`) read-only, then queries that scope by basename.
    ///
    /// Unlike [`Self::lookup_symbol`] (which only sees the console `register_symbol`
    /// name→addr map, populated by the Function-symbol commit arm), this reaches the
    /// `Database` directly, so it sees the **Data** symbols the analysis commit
    /// installs via `add_symbol_mapped` (the RTTI `<Class>::vftable` /
    /// `<Class>::RTTI_*` labels the `rtti` pass emits). The verification hook for
    /// the gated MSVC-RTTI recovery e2e.
    pub fn has_symbol_named(&self, full_name: &str) -> bool {
        let _load = self.arch().load_scope();
        let db = &self.arch().symboltab;
        let (scope, base) = db.resolve_scope_from_symbol_name(full_name, "::", None);
        match scope {
            Some(s) => !db.query_by_name(s, &base).is_empty(),
            None => false,
        }
    }

    /// (kuna) The basename of the FunctionSymbol installed at code-space VMA `vma`, or
    /// `None` if no function is mapped there. Resolves across scopes
    /// (`find_function_across_scopes`, the no-return/FID arm's resolver), so it sees a
    /// namespaced virtual-method function (e.g. `Box::vfunc_0` in scope `Box`).
    ///
    /// The verification hook for the MSVC-RTTI **vftable** e2e (R3): a vtable slot's
    /// target VA should now resolve to a named virtual method — the virtual dispatch
    /// `(**(code **)*p)()` points at this function instead of a bare `DAT_*`.
    pub fn function_named_at(&self, vma: u64) -> Option<String> {
        let code_space = Rc::clone(self.arch().manage().get_default_code_space()?);
        let addr = Address::new(code_space, vma);
        let db = &self.arch().symboltab;
        let (sid, _) = db.find_function_across_scopes(&addr)?;
        Some(db.symbol(sid).get_name().to_string())
    }

    /// (kuna `armframes`) Replay `record` at the analysis commit instead of
    /// searching for frames: a `--jobs` worker passes its parent's.
    pub fn replay_arm_frames(&mut self, record: kuna_analysis::aif::kuna_framereplay::ArmFrameReplay) {
        self.arm_frames = Some(record);
    }

    /// (kuna `armframes`) What the analysis commit's frame recovery decided.
    pub fn arm_frames(&self) -> Option<&kuna_analysis::aif::kuna_framereplay::ArmFrameReplay> {
        self.arm_frames.as_ref()
    }

    /// Confirmed interior entries from the deferred x86 ELF scan.
    pub fn cold_entries(&self) -> Option<&[u64]> {
        self.cold_entries.as_deref()
    }

    /// Use a worker's parent scan of this image at the next analysis commit.
    pub fn replay_cold_entries(&mut self, entries: Vec<u64>) {
        self.cold_entries = Some(entries);
    }

    /// Replay a function inventory another process derived into this one, and
    /// install it through the loader-symbol seam ([`Self::read_loader_symbols`]).
    /// Returns how many entries were new here.
    ///
    /// The `--jobs` worker hand-off (`kuna-cli/src/jobs.rs`): a worker skips
    /// whole-binary function discovery, which is most of its load, but
    /// `FlowInfo::queryCall` reads discovery's PRODUCT, so without the inventory a
    /// call to an entry the worker never discovered renders as a raw constant
    /// instead of the callee's name.
    ///
    /// Strictly additive, which is the whole contract: an address this load
    /// already resolves is left alone, and so is a name it already carries. A
    /// name is installed into the scope its `::` path names, so a second symbol
    /// for one address in a different scope changes which one the across-scopes
    /// display lookup answers with — replacing anything here is how the seeding
    /// buries a name the worker had derived correctly. The taken-name set is
    /// built once rather than probed per entry, so seeding a 33,000-function
    /// inventory is linear.
    ///
    /// Each entry carries what states its name, as the other process's
    /// [`FunctionEntry::origin`] says; `None` where that states nothing.
    pub fn seed_function_inventory(
        &mut self,
        entries: &[(String, Address, Option<NameOrigin>)],
    ) -> KunaResult<usize> {
        let _load = self.arch().load_scope();
        self.callwide_changed();
        self.anonymous_symbols.take();
        let taken: std::collections::HashSet<String> =
            self.symbols.iter().map(|s| s.name.clone()).collect();
        let mut seeded = 0usize;
        for (given, addr, origin) in entries {
            let name = &*kuna_decomp::kuna_symbolnamebound::bound_scope_path(given, "::");
            if taken.contains(name) || self.anonymous_address(name).is_some() {
                continue;
            }
            if self.arch().symboltab.find_function_across_scopes(addr).is_some() {
                continue;
            }
            let object_location = self.object_location_at(addr.get_offset());
            self.symbols.push(ProgramSymbol {
                ordinal: 0,
                name: name.to_string(),
                addr: addr.clone(),
                provenance: if object_location.is_some() {
                    EntryProvenance::DefinedObject
                } else {
                    EntryProvenance::Mapped
                },
                object_location,
                binding: None,
                origin: origin.clone().map(|origin| origin.rewritten(given, name)),
            });
            seeded += 1;
        }
        if seeded > 0 {
            self.read_loader_symbols()?;
        }
        Ok(seeded)
    }

    /// Read the binaryimage's loader symbols into the symbol table as
    /// FunctionSymbols (C++ `Architecture::readLoaderSymbols`, `architecture.cc:347`,
    /// called by `testfunction.cc:160` / `consolemain.cc:104` after load).
    ///
    /// Each loader symbol (name → entry address, already in `self.symbols`) becomes
    /// a `FunctionSymbol` in its (namespace-resolved) scope, so a CALL to that
    /// entry address resolves to the callee's name at flow-analysis time
    /// (`FlowInfo::queryCall`).  Idempotent: a symbol whose function is already in
    /// the table is skipped (the C++ `addFunction` no-ops on an existing match via
    /// `queryFunction`).
    pub fn read_loader_symbols(&mut self) -> KunaResult<()> {
        let _load = self.arch().load_scope();
        self.callwide_changed();
        let type_code = self.arch().types().get_type_code()?;
        let min_size = self.arch().min_funcsymbol_size;
        let num_spaces = self.arch().manage().num_spaces();
        // Clone the (name, addr) pairs so the borrow of `self.arch_mut()` below
        // does not overlap `self.symbols`.
        let records: Vec<(String, Address)> =
            self.symbols.iter().map(|s| (s.name.clone(), s.addr.clone())).collect();
        let aliases = self.function_address_aliases.clone();
        let arch = self.arch_mut();
        for (name, addr) in records {
            let (scope, basename) = arch
                .symboltab
                .find_create_scope_from_symbol_name(&name, "::", None, num_spaces)?;
            // C++ queryFunction: skip if a function already maps this address.
            if arch.symboltab.find_function(scope, &addr).is_some() {
                continue;
            }
            arch.symboltab.add_function(scope, &addr, &basename, min_size, type_code.clone())?;
        }
        let code = arch.manage().get_default_code_space().expect("loaded code space").clone();
        for (alias, canonical) in aliases {
            arch.symboltab.add_function_alias(&Address::new(code.clone(), canonical), &Address::new(code.clone(), alias))?;
        }
        Ok(())
    }

    /// Register a console-created function symbol (the `map function` hook): make
    /// `name`->`addr` resolvable by `load function <name>`.  C++ `Scope::addFunction`
    /// installs the symbol in the symbol table; the kuna console additionally needs
    /// the name->address entry so the (binaryimage-symbol-backed) `load function`
    /// path can find a function the user mapped by hand.  Replaces any prior entry
    /// of the same name.
    ///
    /// Re-registering a name at the address it ALREADY holds keeps that entry's
    /// provenance: an import's synthetic address is an `UndefinedExternal`, and
    /// recomputing it as `Mapped` would make [`Self::resolve_entry`] answer "not
    /// mapped in this input" for an entry it used to select.
    ///
    /// `origin` states what gives the name; a record of the same name at the
    /// same address keeps the origin (where it has one) and the binding it
    /// already has, since a later stream repeating a name does not change
    /// where it came from.
    pub fn register_symbol(&mut self, name: &str, addr: Address, origin: NameOrigin) {
        self.register_symbol_record(name, addr, true, Some(origin));
    }

    /// Refresh a symbol's eligibility when a caller adds or removes an
    /// interior function. The original bounds never suppress entries.
    fn refresh_pc_read_bound(&mut self, vma: u64) {
        let i = self.ppc32_pc_symbols.partition_point(|&(lo, _)| lo < vma);
        if i == 0 {
            return;
        }
        let (lo, hi) = self.ppc32_pc_symbols[i - 1];
        if vma >= hi {
            return;
        }
        let allowed = self.declared_entries.range(lo + 1..hi).next().is_none()
            && self.ppc32_pc_mappings.range(lo + 1..hi).next().is_none();
        let active = &mut self.arch_mut().kuna_ppc32_pc_bodies;
        match active.binary_search(&(lo, hi)) {
            Ok(i) if !allowed => { active.remove(i); }
            Err(i) if allowed => active.insert(i, (lo, hi)),
            _ => {}
        }
    }

    pub(crate) fn note_mapped_function(&mut self, vma: u64) {
        if self.arch().archid.starts_with("PowerPC:") {
            self.ppc32_pc_mappings.insert(vma);
            self.refresh_pc_read_bound(vma);
        }
    }

    /// [`Self::register_symbol`] for one member of an overload set: a record of
    /// the same name at another address stays, as the loader's funcsym stream
    /// keeps it, since every C++ overload and template instance of one
    /// qualified name is a function of its own.
    pub fn register_overload(&mut self, name: &str, addr: Address, origin: NameOrigin) {
        self.register_symbol_record(name, addr, false, Some(origin));
    }

    fn register_symbol_record(&mut self, given: &str, addr: Address, sole: bool, origin: Option<NameOrigin>) {
        // Installing a public label must not erase a function at a different
        // address carrying the same spelling.
        let sole = sole && !self.located_code_labels(&addr).is_some_and(|names| names.iter().any(|n| n == given));
        let name = given;
        let _load = self.arch().load_scope();
        self.callwide_changed();
        self.anonymous_symbols.take();
        if let Some(prior) = self.anonymous_address(name) {
            if sole || prior == addr {
                let index = self.anonymous_entries.binary_search_by_key(
                    &prior.get_offset(), |entry| entry.0,
                ).unwrap();
                self.anonymous_entries.remove(index);
            }
        }
        // (kuna `symbolnamebound`) Same bound as the loader stream above, so an
        // analysis-discovered or hand-mapped name agrees with the scope path the
        // symbol table nests it under.
        let name = &*kuna_decomp::kuna_symbolnamebound::bound_scope_path(name, "::");
        let prior = self.symbols.lookup_at(name, &addr).map(|s| (s.provenance, s.origin.clone(), s.binding.clone()));
        let origin = origin.map(|origin| origin.rewritten(given, name));
        let (prior, origin, binding) = match prior {
            Some((provenance, kept, binding)) => (Some(provenance), kept.or(origin), binding),
            None => (None, origin, None),
        };
        if sole {
            self.symbols.remove_name(name);
        } else {
            self.symbols.remove_name_at(name, &addr);
        }
        let object_location = self.object_location_at(addr.get_offset());
        self.symbols.push(ProgramSymbol {
            ordinal: 0,
            name: name.to_string(),
            addr,
            provenance: prior.unwrap_or(if object_location.is_some() {
                EntryProvenance::DefinedObject
            } else {
                EntryProvenance::Mapped
            }),
            object_location,
            binding,
            origin,
        });
    }

    /// (kuna) The origin of `name`, the name a function symbol at `addr`
    /// carries, for a caller that keeps the name rather than giving one.
    ///
    /// A registered name answers with its record's origin, found under the
    /// name or, for a display name the symbol table shortened to its last
    /// scope component, under the qualified name; at a second address the
    /// image names one function at (`function_address_aliases`), under the
    /// function's own address. A function symbol the engine creates without a
    /// record is an import slot's ([`Self::unrecorded_names`]) or carries the
    /// engine's placeholder for its address (`name_function`, as a lazily
    /// created entry does), which no source states: a symbol so spelled has a
    /// record. Any other name is one the engine cannot state the source of
    /// (a restored symbol database's): `None`.
    fn known_name_origin(&self, name: &str, addr: &Address) -> Option<NameOrigin> {
        let recorded = |at: &Address| {
            if let Some(record) = self.symbols.lookup_at(name, at) {
                return record.origin.clone();
            }
            let qualified = self.arch().symboltab.function_display_name_across_scopes(at)?;
            let shortened = qualified.strip_suffix(name).is_some_and(|scope| scope.ends_with("::"));
            let record = shortened.then(|| self.symbols.lookup_at(&qualified, at)).flatten()?;
            // The display name drops the scope path the record's source spells.
            record.origin.clone().map(|origin| origin.rewritten(&qualified, name))
        };
        let vma = addr.get_offset();
        if let Some(origin) = recorded(addr) {
            return Some(origin);
        }
        if let Some(origin) = self.unrecorded_names.get(&vma) {
            return Some(origin.clone());
        }
        if let (Some(&canonical), Some(space)) = (self.function_address_aliases.get(&vma), addr.get_space()) {
            if let Some(origin) = recorded(&Address::new(Rc::clone(space), canonical)) {
                return Some(origin);
            }
        }
        let (unnamed, origin) = self.name_without_symbol(addr);
        (unnamed == name).then_some(origin)
    }

    /// Record a caller-declared byte extent for the function entered at `vma`
    /// (`declared_extents`); `size <= 0` clears it back to unbounded.
    pub fn declare_extent(&mut self, vma: u64, size: int4) {
        self.callwide_changed();
        self.declared_revision = next_revision();
        if size > 0 {
            self.declared_extents.insert(vma, size);
        } else {
            self.declared_extents.remove(&vma);
        }
    }

    /// The caller-declared byte extent of the function entered at `vma`, or
    /// [`UNBOUNDED_SIZE`] when none was declared — the value every load of that
    /// entry passes as the analysis-size bound.
    pub fn declared_extent(&self, vma: u64) -> int4 {
        self.declared_extents.get(&vma).copied().unwrap_or(UNBOUNDED_SIZE)
    }

    /// Borrow the driver and its declared bounds together for an isolated callee probe.
    pub(crate) fn arch_and_declared_extents(&mut self) -> (&mut Architecture, impl Fn(u64) -> int4 + '_) {
        let extents = &self.declared_extents;
        let arch = self.arch.base_mut().expect("ConsoleProgram: Architecture base present after bootstrap");
        (arch, move |vma| extents.get(&vma).copied().unwrap_or(UNBOUNDED_SIZE))
    }

    /// Is any function extent declared for this program?  Cheap enough to gate a
    /// per-entry lookup in the inventory bulk pass.
    pub fn has_declared_extents(&self) -> bool {
        !self.declared_extents.is_empty()
    }

    /// Did a caller assert a function at `vma` (`function bounds` /
    /// `--define-function`)?
    pub fn is_declared_entry(&self, vma: u64) -> bool {
        self.declared_entries.contains(&self.thumb_normalized(vma))
    }

    /// Record the loader's function entries and split parts, before
    /// discovery registers any entry of its own. An undefined import's
    /// synthetic address is no code entry.
    fn record_loader_functions(&mut self, symbols: &[ProgramSymbol], split_parts: &[(u64, u64)]) {
        let mut entries: Vec<u64> = symbols
            .iter()
            .filter(|s| s.provenance != EntryProvenance::UndefinedExternal)
            .map(|s| self.isa_bit_cleared(s.addr.get_offset()))
            .collect();
        entries.sort_unstable();
        entries.dedup();
        let mut parts: Vec<(u64, u64)> = split_parts
            .iter()
            .map(|&(part, parent)| (self.isa_bit_cleared(part), self.isa_bit_cleared(parent)))
            .collect();
        parts.sort_unstable();
        parts.dedup();
        self.loader_function_entries = entries;
        self.loader_split_parts = parts;
    }

    /// The mask that clears the ISA bit an ARM or MIPS code pointer may carry.
    fn isa_mask(&self) -> u64 {
        if self.description().starts_with("ARM") || self.arch().archid.starts_with("MIPS:") {
            !1
        } else {
            !0
        }
    }

    /// `vma` without the ISA bit an ARM or MIPS code pointer may carry.
    fn isa_bit_cleared(&self, vma: u64) -> u64 {
        vma & self.isa_mask()
    }

    /// Who declares a function at `vma`, counting `pending` as made: the
    /// caller over the loader's symbol table. Entries discovery added are not
    /// declarations.
    pub(crate) fn function_declarer(&self, vma: u64, pending: Option<PendingFunction>) -> Option<Declarer> {
        if pending.is_some_and(|p| p.entry == vma)
            || self.declared_entries.iter().any(|&entry| self.isa_bit_cleared(entry) == vma)
        {
            Some(Declarer::Caller)
        } else {
            self.loader_function_entries.binary_search(&vma).is_ok().then_some(Declarer::Loader)
        }
    }

    /// The `(entry, size, declarer of the size)` of every declared function
    /// whose known extent holds `vma`, counting `pending` as made. A caller's
    /// extent replaces the symbol table's size; an entry with neither has no
    /// known extent.
    ///
    /// The symbol table's sizes are sorted by entry, so only the entries
    /// within the largest size below `vma` are visited.
    pub(crate) fn functions_holding(&self, vma: u64, pending: Option<PendingFunction>) -> Vec<(u64, u64, Declarer)> {
        let mask = self.isa_mask();
        let caller_extent = |entry: u64| match pending.filter(|p| p.entry == entry) {
            Some(p) => p.size,
            None => [entry, entry | 1]
                .into_iter()
                .filter(|&at| at & mask == entry)
                .find_map(|at| self.declared_extents.get(&at))
                .map(|&size| size as u64),
        };
        let sizes = &self.arch().func_sizes;
        let loader_size = |entry: u64| {
            let at = sizes.partition_point(|&(at, _)| at & mask < entry);
            sizes.get(at).filter(|&&(at, _)| at & mask == entry).map(|&(_, size)| size)
        };
        let declared = self
            .declared_entries
            .iter()
            .map(|&entry| entry & mask)
            .chain(pending.map(|p| p.entry))
            .filter_map(|entry| match caller_extent(entry) {
                Some(size) => Some((entry, size, Declarer::Caller)),
                None => Some((entry, loader_size(entry)?, Declarer::Loader)),
            });
        let below = sizes.partition_point(|&(at, _)| at & mask <= vma);
        let symbols = sizes[..below]
            .iter()
            .rev()
            .map(|&(at, size)| (at & mask, size, Declarer::Loader))
            .take_while(|&(entry, _, _)| vma - entry < self.loader_max_size)
            .filter(|&(entry, _, _)| caller_extent(entry).is_none());
        let mut holders: Vec<(u64, u64, Declarer)> = declared
            .chain(symbols)
            .filter(|&(entry, size, _)| entry <= vma && vma - entry < size)
            .collect();
        holders.sort_unstable();
        holders.dedup();
        holders
    }

    /// Are the functions entered at `a` and `b` parts of one function: the
    /// same entry, or split parts of the same parent?
    pub(crate) fn same_function(&self, a: u64, b: u64) -> bool {
        let parts = &self.loader_split_parts;
        let roots = |entry: u64| {
            let start = parts.partition_point(|&(part, _)| part < entry);
            let parents = parts[start..].iter().take_while(move |&&(part, _)| part == entry);
            std::iter::once(entry).chain(parents.map(|&(_, parent)| parent))
        };
        roots(a).any(|root| roots(b).any(|other| other == root))
    }

    /// (kuna, issue #1438) Every declared entry's byte address and how much of
    /// its extent the input maps, in address order.
    pub fn declarations(
        &self,
    ) -> impl Iterator<Item = (u64, crate::kuna_declaredbytes::DeclaredBytes)> + '_ {
        self.declared_bytes.iter().map(|(&vma, decl)| (vma, decl.bytes))
    }

    /// (kuna, issue #1438) One sentence per declared function whose extent is
    /// not wholly mapped, in address order.
    pub fn declaration_notes(&self) -> Vec<String> {
        self.declared_bytes
            .iter()
            .filter_map(|(&vma, decl)| crate::kuna_declaredbytes::note(self, vma, decl))
            .collect()
    }

    /// The sentence for the declaration at `vma` alone.
    pub(crate) fn declaration_note(&self, vma: u64) -> Option<String> {
        let vma = self.thumb_normalized(vma);
        crate::kuna_declaredbytes::note(self, vma, self.declared_bytes.get(&vma)?)
    }

    /// (kuna) Whether `name` is NOT the one the caller declared at `vma`.
    /// `false` sorts first, so a `--define-function <addr>=<name>` spelling is
    /// the reported name of that entry and every other registration at the same
    /// address becomes an alias.
    fn is_not_declared_name(&self, vma: u64, name: &str) -> bool {
        self.declared_names.get(&self.thumb_normalized(vma)).map(String::as_str) != Some(name)
    }

    /// The names at entry `vma`, the one to report first: a caller's
    /// declaration, then any name but a placeholder (by its source, or by its
    /// spelling where no record sources it), then a name a source states
    /// before one the analysis makes up ([`made_up_name`]), then the most
    /// informative spelling ([`entry_name_rank`]), then lexicographic.
    fn sort_entry_names(&self, vma: u64, records: &mut [&ProgramSymbol]) {
        // A binary's own `sub_total` or `sub_401000` is a stated name.
        let placeholder = |record: &ProgramSymbol| match &record.origin {
            Some(origin) => origin.source == NameSource::Placeholder,
            None => is_generic_placeholder_name(&record.name),
        };
        let key = |record: &ProgramSymbol| {
            (
                self.is_not_declared_name(vma, &record.name),
                placeholder(record),
                made_up_name(record.origin.as_ref()),
                entry_name_rank(&record.name),
            )
        };
        records.sort_by(|a, b| key(a).cmp(&key(b)).then_with(|| a.name.cmp(&b.name)));
    }

    // --- the `--assert` override plane (see `crate::assertions`) -------------

    /// Install the caller's assertions.  One outcome slot is reserved per
    /// directive so the report keeps the caller's own order however the
    /// directives are later dispatched.
    pub fn set_assertions(&mut self, directives: Vec<crate::assertions::Directive>) {
        self.arch_mut().stated_jump_targets.clear();
        if directives.iter().any(|directive| matches!(directive.body,
            crate::assertions::Body::Flow { .. }
            | crate::assertions::Body::Callee { .. }
            | crate::assertions::Body::CallProto { .. }
            | crate::assertions::Body::Param { func: None, .. }
            | crate::assertions::Body::Return { func: None, .. }))
        {
            self.callwide_unavailable("selected function flow or storage assertions lack a full image proof");
        }
        self.prototype_checks = Default::default();
        self.assertion_outcomes = vec![None; directives.len()];
        self.function_assertion_slots = directives.iter().enumerate()
            .filter(|(_, d)| d.body.is_function_scoped() && d.body.cross_function_prototype().is_none())
            .map(|(slot, _)| slot).collect();
        self.assertions = directives.into();
    }

    /// The installed assertions, in the order they were given.
    pub fn assertions(&self) -> &[crate::assertions::Directive] {
        &self.assertions
    }

    pub(crate) fn local_directives(&self) -> crate::assertions::LocalDirectives {
        crate::assertions::LocalDirectives { all: self.assertions.clone(), slots: self.function_assertion_slots.clone() }
    }

    pub(crate) fn assertion_applied(&self, slot: usize) -> bool {
        self.assertion_outcomes[slot].as_ref().is_some_and(|o| o.status == "applied")
    }

    /// Record what became of the `i`-th directive.
    pub fn set_assertion_outcome(&mut self, i: usize, outcome: crate::assertions::Outcome) {
        if let Some(slot) = self.assertion_outcomes.get_mut(i) {
            *slot = Some(outcome);
        }
    }

    /// Add `warning` once to directive `i`'s recorded outcome, whatever its status.
    pub(crate) fn add_assertion_warning(&mut self, i: usize, warning: String) {
        let Some(Some(outcome)) = self.assertion_outcomes.get_mut(i) else { return };
        if !outcome.warnings.contains(&warning) {
            outcome.warnings.push(warning);
        }
    }

    /// The per-directive report, one row per installed assertion.
    pub fn assertion_outcomes(&self) -> Vec<crate::assertions::Outcome> {
        self.assertions
            .iter()
            .zip(self.assertion_outcomes.iter())
            .map(|(directive, outcome)| {
                outcome.clone().unwrap_or_else(|| crate::assertions::unclaimed(directive))
            })
            .collect()
    }

    /// The report rows a run that decompiles nothing can settle: every
    /// directive except the per-function ones only a decompile binds.
    pub fn image_assertion_outcomes(&self) -> Vec<crate::assertions::Outcome> {
        self.assertion_outcomes()
            .into_iter()
            .enumerate()
            .filter(|(slot, _)| self.function_assertion_slots.binary_search(slot).is_err())
            .map(|(_, outcome)| outcome)
            .collect()
    }

    /// Park a prototype for `func` (an `assert prototype` directive).
    pub fn set_pending_prototype(
        &mut self,
        func: &str,
        pieces: kuna_decomp::fspec::PrototypePieces,
    ) {
        self.pending_prototypes.insert(func.to_string(), pieces);
    }

    /// The prototype parked for `func`, if any.
    pub fn pending_prototype(&self, func: &str) -> Option<&kuna_decomp::fspec::PrototypePieces> {
        let entry = self.resolve_entry(&EntrySelector::Name(func.to_owned())).ok();
        self.pending_prototype_at(entry.as_ref().map(|e| &e.addr), func)
    }

    pub(crate) fn pending_prototype_at(&self, entry: Option<&Address>, name: &str) -> Option<&kuna_decomp::fspec::PrototypePieces> {
        entry.and_then(|addr| self.pending_prototype_entries.get(addr))
            .or_else(|| self.pending_prototypes.get(name))
    }

    pub(crate) fn remember_prototype(&mut self, target: &crate::assertions::ProtoTarget, pieces: kuna_decomp::fspec::PrototypePieces) {
        crate::kuna_qualifiedstorage::remember(&mut self.pending_prototypes, &mut self.pending_prototype_entries, target, pieces);
    }

    /// Declare a function at `addr` — the in-process twin of the console
    /// `map function <addr> [name]` command (`IfcMapfunction`), plus the extent
    /// the console form cannot express on its own.
    ///
    /// Installs the `FunctionSymbol` (so a CALL here resolves to `name`),
    /// registers the name→address entry (so `load function <name>` and the
    /// whole-binary enumeration both see it), and records `size` as the entry's
    /// declared extent (`0` = unbounded).
    ///
    /// An address that already carries a function symbol is RENAMED rather than
    /// given a second one, but only when the caller named it: the symbol table
    /// keys a function by address, so adding a second symbol there would leave
    /// two names competing for one entry.  With no explicit name, an already-named
    /// address keeps its name and only the extent is recorded; an unnamed one
    /// takes a located image's public label there, else the placeholder.
    ///
    /// The ARM/Thumb mode bit is folded out of `addr` first, so the declaration
    /// lands on the address every later resolution of it uses
    /// ([`Self::resolve_entry`] normalizes the same way) rather than on an odd
    /// shadow entry the loads would never find.
    ///
    /// A declaration under which an installed `jumptable` destination would
    /// enter another function is refused before anything changes.
    ///
    /// `source` states what gives `name`: [`NameSource::Declared`] for a
    /// caller's own declaration. An entry declared without a name keeps the
    /// origin of the name it has, where the engine can state it.
    pub fn declare_function(
        &mut self,
        addr: Address,
        name: Option<&str>,
        size: int4,
        source: NameSource,
    ) -> KunaResult<String> {
        let _load = self.arch().load_scope();
        let addr = match addr.get_space() {
            Some(space) => Address::new(
                std::rc::Rc::clone(space),
                self.thumb_normalized(addr.get_offset()),
            ),
            None => addr,
        };
        let pending = PendingFunction {
            entry: self.isa_bit_cleared(addr.get_offset()),
            size: u64::try_from(size).ok().filter(|&size| size > 0),
        };
        crate::jump_targets::require_declaration_keeps_cases(self, pending)
            .map_err(|reason| KunaError::lowlevel(format!("cannot declare a function at {:#x}: {reason}", self.output_code_offset(pending.entry))))?;
        let explicit = name.map(str::to_string).filter(|n| !n.is_empty());
        let name = match &explicit {
            Some(n) => n.clone(),
            None => self.name_without_symbol(&addr).0,
        };
        crate::kuna_dataname::check_unstated(self.arch(), &addr, &name).map_err(KunaError::lowlevel)?;
        crate::kuna_dataname::forget_under(self, &addr, pending.size.unwrap_or(1), false);
        let type_code = self.arch().types().get_type_code()?;
        let min_size = self.arch().min_funcsymbol_size;
        let num_spaces = self.arch().manage().num_spaces() as int4;
        let arch = self.arch_mut();
        let (scope, basename) =
            arch.symboltab.find_create_scope_from_symbol_name(&name, "::", None, num_spaces)?;
        let name = match arch.symboltab.find_function_across_scopes(&addr) {
            Some((sym, _)) => match &explicit {
                Some(_) => {
                    arch.symboltab.rename_symbol(sym, &basename)?;
                    install_named_call_fixup(arch, sym, &basename);
                    name
                }
                // Nothing asked for: keep the name the image or the analysis gave
                // this entry rather than overwriting it with `sub_<addr>`.
                None => arch.symboltab.symbol(sym).get_display_name().to_string(),
            },
            None => {
                let sym =
                    arch.symboltab.add_function(scope, &addr, &basename, min_size, type_code)?;
                if explicit.is_some() {
                    install_named_call_fixup(arch, sym, &basename);
                }
                name
            }
        };
        let vma = addr.get_offset();
        let origin = match &explicit {
            Some(_) => Some(NameOrigin::new(source)),
            None => self.known_name_origin(&name, &addr),
        };
        self.register_symbol_record(&name, addr.clone(), true, origin);
        self.declare_extent(vma, size);
        self.declared_entries.insert(vma);
        self.refresh_pc_read_bound(vma);
        if let Some(raw) = &mut self.arch_mut().raw_ppc32 {
            raw.explicit.insert(vma);
        }
        let extent = u64::try_from(size).unwrap_or(0);
        let bytes = crate::kuna_declaredbytes::measure(self, vma, extent);
        self.declared_bytes.insert(
            vma,
            crate::kuna_declaredbytes::Declaration { name: name.clone(), size: extent, bytes },
        );
        if explicit.is_some() {
            self.declared_names.insert(vma, name.clone());
            self.declared_revision = next_revision();
            self.seed_declared_libc_prototype(&name, &addr);
        }
        Ok(name)
    }

    /// Declare the pointer word at `slot` an import of `name` -- what an import
    /// table entry tells the loader, stated for an image whose table does not.
    ///
    /// The loader's own model of an import slot: a `FunctionSymbol` named `name`
    /// at the slot, `externref` over the word (so `ActionDeindirect` binds a call
    /// through it to that symbol), and the slot recorded as a pointer word rather
    /// than a function body. A symbol already at the slot is renamed; the
    /// built-in signature for `name` is parked there as `declare_function` does.
    ///
    /// `source` states what gives `name`: [`NameSource::Declared`] for a
    /// caller's own declaration.
    pub fn declare_import(&mut self, slot: Address, name: &str, source: NameSource) -> KunaResult<String> {
        let _load = self.arch().load_scope();
        let Some(space) = slot.get_space().cloned() else {
            return Err(KunaError::lowlevel("import slot has no address space"));
        };
        crate::kuna_dataname::check_unstated(self.arch(), &slot, name).map_err(KunaError::lowlevel)?;
        let first = slot.get_offset();
        let ptr = self.arch().data_org().0 as u64;
        crate::kuna_dataname::forget_under(self, &slot, ptr, false);
        let end = first.saturating_add(ptr);
        let flag = kuna_decomp::varnode::varnode_flags::externref;
        self.arch_mut().symboltab.set_property_range(flag, &slot, &Address::new(Rc::clone(&space), end));
        crate::assertions::repaint_covered_symbols(self, &space, first, end, flag);
        let type_code = self.arch().types().get_type_code()?;
        let min_size = self.arch().min_funcsymbol_size;
        let num_spaces = self.arch().manage().num_spaces() as int4;
        let arch = self.arch_mut();
        let (scope, basename) =
            arch.symboltab.find_create_scope_from_symbol_name(name, "::", None, num_spaces)?;
        let sym = match arch.symboltab.find_function_across_scopes(&slot) {
            Some((sym, _)) => {
                arch.symboltab.rename_symbol(sym, &basename)?;
                sym
            }
            None => arch.symboltab.add_function(scope, &slot, &basename, min_size, type_code)?,
        };
        install_named_call_fixup(arch, sym, &basename);
        self.import_slots.insert(first, end);
        self.register_symbol(name, slot.clone(), NameOrigin::new(source));
        self.declared_revision = next_revision();
        self.seed_declared_libc_prototype(name, &slot);
        Ok(name.to_string())
    }

    /// Ensure a `FunctionSymbol` exists at `addr` without asserting that the
    /// address has a body. Used by an addressed CLI run that needs a symbol for
    /// prototype directives before selection.
    pub fn ensure_function_symbol(&mut self, addr: Address) -> KunaResult<String> {
        let _load = self.arch().load_scope();
        let addr = match addr.get_space() {
            Some(space) => Address::new(
                std::rc::Rc::clone(space),
                self.thumb_normalized(addr.get_offset()),
            ),
            None => addr,
        };
        let (name, origin) = match self.arch().symboltab.find_function_across_scopes(&addr) {
            Some((sym, _)) => {
                let name = self.arch().symboltab.symbol(sym).get_display_name().to_string();
                let origin = self.known_name_origin(&name, &addr);
                (name, origin)
            }
            None => {
                let (name, origin) = self.name_without_symbol(&addr);
                let type_code = self.arch().types().get_type_code()?;
                let min_size = self.arch().min_funcsymbol_size;
                let num_spaces = self.arch().manage().num_spaces() as int4;
                let arch = self.arch_mut();
                let (scope, basename) = arch
                    .symboltab
                    .find_create_scope_from_symbol_name(&name, "::", None, num_spaces)?;
                arch.symboltab
                    .add_function(scope, &addr, &basename, min_size, type_code)?;
                (name, Some(origin))
            }
        };
        self.register_symbol_record(&name, addr, true, origin);
        Ok(name)
    }

    /// (kuna `declaredlibcproto`) Park the built-in libc signature for `name` on the
    /// FunctionSymbol at `addr`, when the tables know the name.
    ///
    /// The load-time prototype passes match names the image carries, so a stripped
    /// target that only has the name because the operator declared it gets nothing
    /// from them and its call sites keep rendering `f()`. The park is ADDRESS-keyed:
    /// `ActionDefaultParams` reads a callee prototype by entry address, and the
    /// by-name query answers out of the global scope, which is the wrong symbol
    /// whenever two share a spelling (an import thunk and its IAT slot).
    ///
    /// A silent no-op when neither table knows the name, or when the declaration
    /// named an entry whose prototype something states: the caller, the debug
    /// information, or the table for the import the loader binds there, which a
    /// new name does not change. Returns whether the libc table seeded a signature;
    /// the SDK table's (`wintypes`) sets its own calling convention and returns `false`.
    fn seed_declared_libc_prototype(&mut self, name: &str, addr: &Address) -> bool {
        if self.mips_library_vetoes.contains(&addr.get_offset()) { return false; }
        if self.arch().symboltab.stated_prototype(addr).is_some() { return false; }
        let (_addr_size, word_size) = self.arch().data_org();
        // The ABI policy is the load-time pass's decision, not a fresh one:
        // only an image the target gate accepted may be handed the glibc field
        // layouts (see `Self::libctypes_glibc`), and a non-x86-64 LP64 image gets
        // the LP64-portable set, fielded unless the run asked for `opaque`
        // (`Self::libctypes_lp64_portable` / `_lp64_opaque`).
        let naming = if self.libctypes_refused {
            kuna_analysis::protos::LibcNaming::Off
        } else if self.libctypes_bionic_aarch64 {
            kuna_analysis::protos::LibcNaming::BionicAArch64
        } else if self.libctypes_lp64_opaque {
            kuna_analysis::protos::LibcNaming::Lp64Opaque
        } else if self.libctypes_lp64_portable {
            kuna_analysis::protos::LibcNaming::Lp64Portable
        } else if self.libctypes_glibc {
            kuna_analysis::protos::LibcNaming::Glibc
        } else {
            kuna_analysis::protos::LibcNaming::Opaque
        };
        let pieces = {
            let types = self.arch().types();
            kuna_analysis::protos::declared_libc_prototype(name, types, word_size, naming, self.libc_platform)
        };
        let whole = kuna_decomp::kuna_typedcallabi::returns_doubles_whole(self.arch());
        let pieces = pieces.filter(|p| whole || !kuna_decomp::kuna_typedcallabi::declares_a_float(p));
        if let Some(pieces) = pieces {
            self.arch_mut().set_function_prototype_pieces_at(addr, pieces);
            return true;
        }
        if !self.arch().analysis_wintypes {
            return false;
        }
        // (kuna `wintypes`) The SDK's declaration, with its own calling
        // convention: not a libc signature, so the caller keeps its model.
        let arch = self.arch();
        let Some((pieces, cdecl)) =
            kuna_analysis::protos::kuna_wintypes::declared_prototype(name, &arch.archid, arch.types(), word_size)
        else {
            return false;
        };
        let model = if cdecl { arch.get_model("__cdecl").cloned() } else { None };
        let arch = self.arch_mut();
        arch.image_sdk_types = true;
        arch.sdk_constants = Some(kuna_analysis::protos::kuna_wintypes::constants_line);
        arch.sdk_prototype = Some(kuna_analysis::protos::kuna_wintypes::API);
        arch.set_function_prototype_pieces_at(addr, pieces);
        if let Some(model) = model {
            arch.set_function_prototype_model_at(addr, model);
        }
        false
    }

    /// (kuna) Build the `map addr`-shaped stack-symbol specs for the DWARF stack
    /// LOCALS parked on the function whose entry VMA is `func_addr` (DWARF subtask 3).
    ///
    /// Returns `(name, type, stack_Address, flags)` tuples in the exact shape
    /// `Funcdata::seed_mapped_symbols` consumes — `IfcDecompile` appends them to the
    /// `mapped_symbols` it threads into the decompile drive, so each parked DWARF
    /// local is re-seeded into the rebuilt `Funcdata`'s `ScopeLocal` as a
    /// `typelock|namelock` stack symbol (the typelock keeps the DWARF type through
    /// propagation; the namelock keeps the DWARF name). The stack `Address` is built
    /// here against the live stack space (`getStackSpace`), wrapping the signed
    /// `stack_offset` to the space's unsigned offset (the same convention as the
    /// console `map addr s<off>` directive — e.g. copytrim.xml's
    /// `map addr s0xffffffffffffffe4`). Empty when the function has no parked locals
    /// or the architecture has no stack space.
    /// Intersecting locals share one backing symbol; they never become
    /// independent C objects merely because debug information names both views.
    pub fn dwarf_locals_for(
        &self,
        func_addr: u64,
    ) -> Vec<(String, Rc<kuna_decomp::dtype::Datatype>, Address, kuna_base::types::uint4)> {
        use kuna_decomp::varnode::varnode_flags;
        let Some(locals) = self.dwarf_locals.get(&func_addr) else {
            return Vec::new();
        };
        let Some(stack) = self.arch().manage().get_stack_space() else {
            return Vec::new();
        };
        let flags = varnode_flags::typelock | varnode_flags::namelock;
        crate::kuna_dwarfstack::coalesce(
            self.arch().types(),
            func_addr,
            locals.clone(),
            stack.wrap_offset(u64::MAX),
        )
            .into_iter()
            .map(|(name, ty, off)| {
                // Wrap the signed stack offset to the stack space's unsigned address
                // (negative locals live at the high end of the unsigned range, the
                // `map addr s0xffff...` convention).
                let waddr = stack.wrap_offset(off as u64);
                (
                    name,
                    ty,
                    Address::new(Rc::clone(stack), waddr),
                    flags,
                )
            })
            .collect()
    }

    /// Add a successfully applied byte overlay to the deferred walk, clipped
    /// to executable mappings. Unwritten virtual tails remain outside its ranges.
    pub(crate) fn note_materialized_bytes(&mut self, addr: &Address, size: usize) {
        self.rust_profile_image_modified = true;
        // Only proven data writes preserve caller evidence from the ELF.
        // The overlay has already been installed when this method runs.
        if (!self.ppc32_pc_symbols.is_empty() || self.pending_analysis.iter().any(|(_, out)| !out.ppc32_pc_bodies.is_empty()))
            && !self.arch().translate().loader_rc().try_borrow().is_ok_and(|image| {
                (0..size).all(|i| {
                    image.backing_segment_flags(addr.get_offset().wrapping_add(i as u64))
                        .is_some_and(|flags| flags & section_flags::DATA != 0 && flags & section_flags::CODE == 0)
                })
            })
        {
            self.ppc32_pc_symbols.clear();
            self.arch_mut().kuna_ppc32_pc_bodies.clear();
            self.arch_mut().kuna_ppc32_pc_calls.clear();
            for (_, out) in &mut self.pending_analysis {
                out.ppc32_pc_bodies.clear();
                out.ppc32_pc_calls.clear();
            }
        }
        self.callwide_unavailable("effective byte overlays require a new complete image proof");
        if self.pending_entry_thumb.is_none()
            || !self.analysis_code_space.as_ref().zip(addr.get_space())
                .is_some_and(|(code, space)| Rc::ptr_eq(code, space))
        {
            return;
        }
        let start = addr.get_offset();
        let Some(end) = start.checked_add(size as u64) else {
            return;
        };
        let spans: Vec<_> = self.sections().into_iter()
            .filter_map(|(base, size, flags)| {
                if flags & section_flags::CODE == 0 {
                    return None;
                }
                let first = start.max(base);
                let last = end.min(base.checked_add(size)?);
                (first < last).then(|| (first, last - first))
            })
            .collect();
        if let Some(pending) = self.pending_entry_thumb.as_mut() {
            pending.executable_ranges.extend(spans);
        }
    }

    /// Flag each installed function a no-return fact names.
    fn mark_no_return(&mut self, facts: &[kuna_analysis::pass::NoReturnFact]) {
        let Some(code_space) = self.analysis_code_space.clone() else {
            return;
        };
        let trace = kuna_analysis::noreturn_propagate::tracing();
        for fact in facts {
            let addr = Address::new(Rc::clone(&code_space), fact.addr);
            let sid = self.arch().symboltab.find_function_across_scopes(&addr).map(|(sid, _)| sid);
            if let Some(sid) = sid {
                if trace {
                    eprintln!("noreturn-fact {:#x} {}", fact.addr, fact.name);
                }
                self.arch_mut().symboltab.set_function_no_return(sid, true);
            }
        }
    }

    fn raw_discovery(
        &self,
        code_space: &Rc<AddrSpace>,
        for_fid: bool,
        mut assertion_roots: BTreeSet<u64>,
        declared: &[u64],
    ) -> RawDiscovery {
        let exec = subtract_spans(
            self.sections()
                .into_iter()
                .filter(|(_, _, flags)| {
                    flags & section_flags::CODE != 0 && flags & section_flags::NOLOAD == 0
                })
                .map(|(addr, size, _)| (addr, addr.saturating_add(size)))
                .collect(),
            &self.raw_excluded_spans,
        );
        let seeds: Vec<u64> =
            self.pending_synthetic_entries.iter().map(|addr| addr.get_offset()).collect();
        assertion_roots.retain(|&vma| exec.iter().any(|&(lo, hi)| (lo..hi).contains(&vma)));
        let declared: Vec<u64> = declared.iter().copied()
            .filter(|&vma| exec.iter().any(|&(lo, hi)| (lo..hi).contains(&vma)))
            .collect();
        let arch = self.arch();
        let translate = arch.translate();
        // Keep speculative discovery from changing the context used to hash an
        // entry. An explicit ARM ISA selects the raw ARM32 path, which decodes
        // in discarded scopes and returns its modes as paints, so TMode stays
        // writable for its candidate walk.
        let _scope = if for_fid { translate.decode_context_scope() } else { None };
        kuna_analysis::listing::kuna_rawdiscover::discover(
            arch, translate, code_space, &exec, &seeds, assertion_roots, &declared,
            self.mz_evidence.as_ref(),
        )
    }

    /// Apply raw ARM32 discovery's mode paints in a context scope that drops
    /// them again, so a read such as FID decodes as the decompiler will.
    pub fn raw_mode_scope(
        &self,
        mode_paints: &[kuna_analysis::pass::ContextPaint],
    ) -> Option<kuna_sleigh::kuna_contextscope::ContextScope<'_>> {
        if mode_paints.is_empty() {
            return None;
        }
        let code_space = self.analysis_code_space.as_ref()?;
        let arch = self.arch();
        let scope = arch.translate().context_scope()?;
        for paint in mode_paints {
            let begin = Address::new(Rc::clone(code_space), paint.addr);
            let _ = arch.with_context_db_mut(|db| match paint.end {
                Some(end) => {
                    let end = Address::new(Rc::clone(code_space), end);
                    db.set_variable_region(paint.var.as_bytes(), &begin, &end, paint.value)
                }
                None => db.set_variable(paint.var.as_bytes(), &begin, paint.value),
            });
        }
        Some(scope)
    }

    /// Obtain the raw discovery partition for read-only FID lookup before commit,
    /// with the mode paints to hash it under ([`Self::raw_mode_scope`]).
    pub fn pending_raw_listing_for_fid(
        &self,
    ) -> KunaResult<(Listing, Vec<kuna_analysis::pass::ContextPaint>)> {
        if !self.raw_dumps {
            return Err(KunaError::lowlevel("FID raw discovery requires a headerless image"));
        }
        let code_space = self.analysis_code_space.as_ref()
            .ok_or_else(|| KunaError::lowlevel("no pending raw code space"))?;
        let found = self.raw_discovery(code_space, true, BTreeSet::new(), &[]);
        let listing = found.listing
            .ok_or_else(|| KunaError::lowlevel("no pending raw entries to discover"))?;
        Ok((listing, found.mode_paints))
    }

    /// Discovery runs before the assertions are applied. Let it see the jumps they state.
    fn note_declared_jumps(&mut self) {
        let jumps = self.assertions().iter().filter_map(|directive| {
            let crate::assertions::Body::JumpTable { addr, targets } = &directive.body else { return None };
            let offset = |&at: &u64| self.input_address_offset(at).ok();
            Some((offset(addr)?, targets.iter().map(offset).collect::<Option<Vec<_>>>()?))
        }).collect();
        self.arch_mut().kuna_declared_jumps = jumps;
    }

    /// (kuna `rawdiscover`) Extend [`Self::pending_synthetic_entries`] with every
    /// function the headerless-image discovery finds: the targets of every direct
    /// call in the executable bytes, plus the direct-call closure of those and
    /// the seeds.
    ///
    /// Seeds and executable bounds both come from the raw loader: the caller's
    /// `--entry` addresses, and the synthetic `CODE` section it publishes for
    /// the whole file. A seed is never dropped, so the inventory can only grow;
    /// an image whose bytes hold no direct call returns unchanged.
    ///
    /// (kuna #1288) The DOS exits of a real-mode image are parked for the flow,
    /// and the functions they make no-return are returned for the caller to
    /// mark once the entries are installed.
    fn discover_raw_entries(
        &mut self,
        flags: &mut dyn Iterator<Item = (u64, Option<u64>)>,
        mode_paints: &mut Vec<kuna_analysis::pass::ContextPaint>,
    ) -> Vec<kuna_analysis::pass::NoReturnFact> {
        let Some(code_space) = self.analysis_code_space.clone() else {
            return Vec::new();
        };
        let fid_db = if self.arch().analysis_listing && self.arch().analysis_fid
            && self.raw_dumps
        {
            kuna_analysis::fid::configured_database_path()
        } else {
            None
        };
        let (assertion_roots, declared) = if is_arm32_language(&self.arch().archid) {
            crate::assertions::raw_extent_roots(self, flags)
        } else {
            (BTreeSet::new(), Vec::new())
        };
        let mut found = self.raw_discovery(&code_space, fid_db.is_some(), assertion_roots, &declared);
        if let Some(path) = fid_db {
            // Entry-only ARM32 declarations consume the partition for their
            // extents; FID then hashes the ordinary partition, as `fid query` does.
            let listing = match found.listing.take() {
                Some(listing) => Some(listing),
                None => self.raw_discovery(&code_space, true, BTreeSet::new(), &declared).listing,
            };
            if let Some(listing) = listing {
                let mut out = {
                    let _modes = self.raw_mode_scope(&found.mode_paints);
                    kuna_analysis::fid::FidPass::run_raw(self.arch(), &listing, &path)
                };
                out.sanitize_names(kuna_decomp::kuna_symbolnamechars::symbolnamechars_mode());
                self.pending_analysis.push(("fid", out));
            }
        }
        let known: BTreeSet<u64> = self.pending_synthetic_entries.iter()
            .map(|addr| addr.get_offset())
            .collect();
        for &vma in &found.entries {
            if known.contains(&vma) {
                continue;
            }
            self.pending_synthetic_entries.push(Address::new(Rc::clone(&code_space), vma));
        }
        self.flow_ends = found.flow_ends;
        *mode_paints = found.mode_paints;
        let arch = self.arch_mut();
        arch.dos_exit_sites = found.dos_exits.sites;
        arch.kuna_raw_thumb_call_returns = found.call_returns;
        found.dos_exits.noreturn
    }

    /// (kuna) Commit the stashed per-pass analysis facts, gated by the per-pass
    /// `--option <id> on|off` enable flags — the deferred half of the analysis
    /// boundary (conflict #4). Called from `IfcReadSymbols` (`read symbols`), which
    /// runs AFTER the CLI's `option` lines, so a disabled pass's facts are
    /// dropped here rather than committed.
    ///
    /// Raw-image and TE entries are named and installed here for the same
    /// ordering reason: their synthetic names must honor the active `namestyle`
    /// option.
    ///
    /// Drains the stash (so a second `read symbols` does not re-commit), merges
    /// only the **enabled** passes' outputs in pass order, and commits the merged
    /// [`AnalysisOutput`] via [`commit_analysis_output`]. A no-op when nothing is
    /// stashed (the XML datatest path — parity is structurally untouched).
    ///
    /// (kuna, PR6) This is also the **deferred Listing build** point: the Listing
    /// is gated on `--option listing on`, a flag the CLI sets after `load file`,
    /// so the Listing — and any pass that reads it (e.g. discovered-no-return) —
    /// is built/run HERE (when the flag is finally in effect), not at load. When
    /// `arch.analysis_listing` is on, the stashed image bytes are re-parsed, the
    /// Listing is built, and the enabled Listing-consumer passes run; their
    /// defensively re-gated facts merge into the same `merged` output committed
    /// below. Fast inventory or an explicit Rust profile request can also need
    /// this Listing while the ordinary Listing-consumer gates remain off.
    pub fn commit_pending_analysis(&mut self) -> KunaResult<()> {
        self.commit_pending_analysis_with_raw_extent_roots(&mut std::iter::empty())
    }

    /// Commit, using declared ARM32 raw entry points only to measure otherwise
    /// unknown natural extents. The caller still applies its declarations
    /// after commit, in the normal order.
    pub fn commit_pending_analysis_with_raw_extent_roots(
        &mut self,
        flags: &mut dyn Iterator<Item = (u64, Option<u64>)>,
    ) -> KunaResult<()> {
        self.root_plain_seeds();
        self.commit_image_analysis(flags)?;
        self.apply_pending_seeds()
    }

    /// The commit of the image itself, which knows of no seeded context.
    fn commit_image_analysis(
        &mut self,
        flags: &mut dyn Iterator<Item = (u64, Option<u64>)>,
    ) -> KunaResult<()> {
        let _load = self.arch().load_scope();
        let rust_profile_request = self.rust_profile_request.take();
        let apply_rust_names = std::mem::take(&mut self.rust_profile_apply);
        if apply_rust_names && (self.rust_profile_image_modified || self.analysis_image.is_none()) {
            return Err(KunaError::lowlevel("Rust signature application requires an unmodified object image before its analysis commit"));
        }
        let mut raw_mode_paints = Vec::new();
        if !self.pending_synthetic_entries.is_empty() {
            // (kuna `rawdiscover`) A headerless image reaches this point holding
            // only the `--entry` addresses the caller typed, because the
            // object-file discovery tier below declines without an
            // `object::File`. Discover the rest first, so the entries it finds
            // are named and installed by the same loop.
            let dos_noreturn = if self.container == ProgramContainer::Raw {
                self.note_declared_jumps();
                self.discover_raw_entries(flags, &mut raw_mode_paints)
            } else {
                Vec::new()
            };
            let entries = std::mem::take(&mut self.pending_synthetic_entries);
            let raw_names = std::mem::take(&mut self.pending_entry_names);
            let table_names = std::mem::take(&mut self.pending_table_names);
            let mut names: BTreeMap<u64, (String, NameOrigin)> = BTreeMap::new();
            let mut used_names: BTreeMap<String, u64> = BTreeMap::new();
            if let Some(image) = &self.located {
                for entry in &entries {
                    let offset = entry.get_offset();
                    if let Some(name) = self.located_code_name(entry) {
                        let source = if image.functions.contains_key(&offset) { NameSource::DebugInfo } else { NameSource::SymbolTable };
                        names.insert(offset, (name.to_string(), NameOrigin::new(source)));
                        used_names.insert(name.to_string(), offset);
                    }
                }
            }
            if !raw_names.is_empty() || !table_names.is_empty() {
                let mode = kuna_decomp::kuna_symbolnamechars::symbolnamechars_mode();
                let sanitize = |raw: &str| {
                    let clean =
                        kuna_decomp::kuna_symbolnamechars::sanitize_symbol_name(raw, mode);
                    kuna_decomp::kuna_symbolnamebound::bound_scope_path(&clean, "::").into_owned()
                };
                for (offset, raw) in raw_names {
                    let bounded = sanitize(&raw);
                    if let Some(&other) = used_names.get(&bounded) {
                        return Err(KunaError::lowlevel(format!(
                            "memory map: entries 0x{:x} and 0x{:x} both sanitize to {bounded:?}",
                            self.output_code_offset(other),
                            self.output_code_offset(offset),
                        )));
                    }
                    used_names.insert(bounded.clone(), offset);
                    // A memory map's named entry is the caller's declaration.
                    let origin = NameOrigin::spelled(NameSource::Declared, &bounded, raw);
                    names.insert(offset, (bounded, origin));
                }
                for (offset, raw) in table_names {
                    let bounded = sanitize(&raw);
                    if !names.contains_key(&offset) && !used_names.contains_key(&bounded) {
                        used_names.insert(bounded.clone(), offset);
                        // A CMSIS handler name the vector table's slot gives.
                        let origin = NameOrigin::spelled(NameSource::Composed, &bounded, raw);
                        names.insert(offset, (bounded, origin));
                    }
                }
            }
            let mut symbols = Vec::with_capacity(entries.len());
            for addr in entries {
                let offset = addr.get_offset();
                let (name, origin) = match names.remove(&offset) {
                    Some(named) => named,
                    None => {
                        let base = self.arch().name_function(&addr);
                        let mut candidate = base.clone();
                        let mut suffix = 2u32;
                        while used_names.contains_key(&candidate) {
                            candidate = format!("{base}_{suffix}");
                            suffix += 1;
                        }
                        used_names.insert(candidate.clone(), offset);
                        (candidate, NameOrigin::new(NameSource::Placeholder))
                    }
                };
                symbols.push(ProgramSymbol {
                    ordinal: 0,
                    name,
                    addr,
                    object_location: None,
                    binding: None,
                    provenance: EntryProvenance::Mapped,
                    origin: Some(origin),
                });
            }
            for symbol in symbols {
                self.symbols.push(symbol);
            }
            self.read_loader_symbols()?;
            self.mark_no_return(&dos_noreturn);
        }
        self.commit_mapped_labels()?;
        // (kuna `entrythumbflow`) The entry-reachable Thumb walk, taken out of
        // the pending slot BEFORE it runs so a failure cannot leave it armed for
        // the next commit. Its paints join the gated stash under their own id.
        if let Some(pending) = self.pending_entry_thumb.take() {
            let code_space = self.analysis_code_space.clone().ok_or_else(|| {
                KunaError::lowlevel("no code space for the deferred entry context walk")
            })?;
            // Only enabled load-time passes can supply no-return facts
            // to this walk, just as at the later Listing and fact commit.
            let noreturn: Vec<u64> = self
                .pending_analysis
                .iter()
                .filter(|(id, _)| analysis_pass_enabled(self.arch(), id))
                .flat_map(|(_, out)| out.noreturn.iter().map(|fact| fact.addr))
                .collect();
            let flow = kuna_analysis::listing::kuna_entrythumbflow::entry_thumb_flow(
                self.arch(),
                &code_space,
                &pending.executable_ranges,
                pending.entry,
                &noreturn,
            )?;
            if flow.truncated {
                let path = self.image_path();
                kuna_base::notes::say_once(
                    &path,
                    &format!(
                        "[kuna entrythumbflow] {path}: the Thumb context walk from the entry stopped at {} instructions; code it did not reach decodes as A32 (use --isa thumb for a wholly Thumb image)",
                        kuna_analysis::listing::kuna_entrythumbflow::MAX_INSTRUCTIONS
                    ),
                );
            }
            if !flow.paints.is_empty() {
                // Written to the database NOW, not only stashed: the deferred
                // Listing consumers below decode the same bytes before the
                // stash is committed, and on a PE they would read Thumb code
                // as A32. The stash still carries the facts so the commit's
                // record and replay are complete.
                for paint in &flow.paints {
                    let begin = Address::new(Rc::clone(&code_space), paint.addr);
                    let end = paint.end.map(|end| Address::new(Rc::clone(&code_space), end));
                    self.arch().with_context_db_mut(|db| match end {
                        Some(end) => db.set_variable_region(
                            paint.var.as_bytes(),
                            &begin,
                            &end,
                            paint.value,
                        ),
                        None => db.set_variable(paint.var.as_bytes(), &begin, paint.value),
                    })?;
                }
                let mut output = kuna_analysis::pass::AnalysisOutput::default();
                output.context_paints = flow.paints;
                self.pending_analysis.push(("entrythumbflow", output));
            }
        }
        // A TE image has no `object::File`, so the discovery tier cannot run
        // over it at all: say so once rather than report an inventory of one in
        // silence. Stated unconditionally because it is a property of the
        // container, not of this run's options.
        if self.container == ProgramContainer::Te {
            let path = self.image_path();
            kuna_base::notes::say_once(
                &path,
                &format!(
                    "[kuna te] {path}: a UEFI TE image has no object-file view, so function discovery cannot run; the inventory is the container entry plus any declared boundaries"
                ),
            );
        }
        if self.pending_analysis.is_empty() && self.loader_data_objects.is_empty()
            && rust_profile_request.is_none()
        {
            // Drop the deferred-Listing stash too: nothing to commit against, and
            // a session with no analysis tier (XML path) must not build a Listing.
            self.analysis_image = None;
            return Ok(());
        }
        let pending = std::mem::take(&mut self.pending_analysis);
        let Some(code_space) = self.analysis_code_space.take() else {
            // No code space captured (should not happen on the ELF path); nothing
            // to commit against.
            self.analysis_image = None;
            return Ok(());
        };
        // The addresses the load-time Known passes flagged no-return / call-fixup'd
        // (read off the pending split before it is consumed) — seed metadata the
        // deferred Listing build hands to the discovered-no-return consumer so it
        // skips already-modeled callees and seeds the fixpoint's terminal set.
        let mut noreturn_seed_addrs: Vec<u64> = pending
            .iter()
            .filter(|(id, _)| analysis_pass_enabled(self.arch(), id))
            .flat_map(|(_, out)| out.noreturn.iter().map(|f| f.addr))
            .collect();
        if self.arch().analysis_listing {
            noreturn_seed_addrs.extend(self.function_entries().filter_map(|(_, addr)| {
                self.arch()
                    .symboltab
                    .function_is_no_return_across_scopes(addr)
                    .then_some(addr.get_offset())
            }));
        }
        // Filter by the per-pass enable flags (default-on, set by the user's
        // `--option <id> on|off`), then merge the survivors in pass order.
        let mut merged = kuna_analysis::pass::AnalysisOutput::default();
        let mut zero_size_data_names = Vec::new();
        let mut input_context_paints = Vec::new();
        for (id, out) in pending {
            if id == "input_isa" {
                input_context_paints.extend(out.context_paints);
                continue;
            }
            if analysis_pass_enabled(self.arch(), id) {
                if id == "dwarf_lines" {
                    if let Some((_, bytes, _)) = &self.analysis_image {
                        merged.merge(kuna_analysis::passes::run_dwarf_lines(bytes, self.arch()));
                    }
                } else {
                    merged.merge(out);
                }
            }
        }
        // Remember which entries came from the walk of a local bcl.
        // Earlier roots and named functions have independent evidence.
        let mut pc_roots = Vec::new();
        // (kuna, PR6 + operand_refs) Deferred decode-driven passes, run at the
        // commit point because they decode through the engine `Translate` whose
        // program loadimage is only attached AFTER the load-time pass list
        // (`set_loader` in `bootstrap_from_object`). Each is gated on its own
        // `--option` flag (now in effect). Default-off (both) ⇒ skipped ⇒ zero cost.
        // Real-object path only (the XML path stashes no image). The stash is consumed
        // once and shared by both deferred passes.
        let mut android_calls = None;
        let want_listing = self.arch().analysis_listing;
        let want_fast_funcdisc = self.arch().analysis_fast_funcdisc;
        let want_operand_refs = self.arch().analysis_operand_refs;
        let want_wide32_alone = self.arch().analysis_widestrings32 && !want_operand_refs;
        // (kuna) The full byte-pattern entry sweep is deferred here too — not
        // because it decodes, but because its gate is only known now. Registered at
        // load it swept the whole image on every binary and was discarded whenever
        // the gate was off (the default). See `passes::run_deferred_entry_passes`.
        if self.analysis_image.is_some() {
            if let Some((path, bytes, import_proofs)) = self.analysis_image.take() {
                let profile_request = if rust_profile_request.is_some() {
                    match RustProfileReport::reject_unsupported(&bytes) {
                        Some(report) => {
                            if apply_rust_names {
                                return Err(KunaError::lowlevel("unsupported image: Rust signature application requires a linked little-endian x86-64 ELF image"));
                            }
                            self.rust_profile_report = Some(report);
                            None
                        }
                        None => rust_profile_request.as_ref(),
                    }
                } else {
                    None
                };
                let _import_proofs =
                    kuna_analysis::loader::ImportProofScope::resume(&bytes, Some(import_proofs));
                if self.arch().android_jni {
                    android_calls = crate::kuna_androidjni::collect(self.arch(), &bytes, &mut merged)?;
                }
                let image_path = std::path::Path::new(&path);
                let image_path = image_path.exists().then_some(image_path);
                    // Deferred entry-discovery passes FIRST: their entries must be
                    // in `merged` before `committed_entry_seeds` is read below, which
                    // is what hands the load-time inventory to the Listing walk as
                    // extra roots (`armdiscseed`).
                    {
                        let arch = self.arch();
                        let cold = arch.archid.starts_with("x86:") && analysis_pass_enabled(arch, "coldentry");
                        let replay = self.cold_entries.as_deref().filter(|_| cold);
                        if let Some(entries) = replay {
                            // These entries seed the Listing and survive the later FDE filter.
                            merged.fde_interior_entries.extend_from_slice(entries);
                        }
                        let entry_out = kuna_analysis::passes::run_deferred_entry_passes_without_image(
                            &bytes,
                            arch,
                            image_path,
                            &|id| analysis_pass_enabled(arch, id) && !(replay.is_some() && id == "coldentry"),
                        );
                        for (id, out) in entry_out {
                            if cold && id == "coldentry" {
                                self.cold_entries = Some(out.fde_interior_entries.clone());
                            }
                            merged.merge(out);
                        }
                    }
                    // Deferred Listing build + consumer/fast-inventory run, gated
                    // on the matching option. The call-fixup seed list is the names
                    // the load-time pass flagged resolved to addresses via the
                    // (already installed) symbol table.
                    if want_listing || want_fast_funcdisc || profile_request.is_some() {
                        let mut committed_entry_seeds = merged.entries.clone();
                        committed_entry_seeds.sort_unstable();
                        committed_entry_seeds.dedup();
                        let arch = self.arch();
                        // The call-fixup seed list is empty: a fixup'd callee is also
                        // skipped via the consumer's no-return-disc `function_at(..)`
                        // checks, and there is no fixup-address index here. The
                        // no-return seeds (above) are the load-bearing skip set.
                        //
                        // (kuna `armdiscseed`) The entries the load-time oracles have
                        // already agreed on are handed over as extra walk roots. They
                        // are read off `merged` rather than recomputed, so a pass whose
                        // gate rejected it above never seeds the walk either.
                        // The walk's thread plan (`kuna --jobs N`): built HERE,
                        // once, because this is where the engine is and because
                        // the Listing is rebuilt several times below. The image
                        // share it takes is released with the plan, before any
                        // later writer of the loader's bytes.
                        let plan = kuna_analysis::listing::WalkPlan::from_env(arch);
                        let mut rust_report = None;
                        let mut walked = self.keeps_walked_spans().then(Vec::new);
                        let observed = profile_request.is_some() || walked.is_some();
                        let mut observe = |file: &object::File<'_>, listing: &kuna_analysis::listing::Listing| {
                            if let Some(request) = profile_request {
                                rust_report = Some(request.evaluate(file, listing));
                            }
                            if let Some(walked) = &mut walked {
                                walked.extend(listing.instructions().map(|(&at, insn)| (at, at + u64::from(insn.len))));
                            }
                        };
                        let observer = observed.then(|| {
                            &mut observe as &mut dyn FnMut(&object::File<'_>, &kuna_analysis::listing::Listing)
                        });
                        let consumer_out = kuna_analysis::passes::run_listing_consumers_replaying_observed(
                            &bytes,
                            arch,
                            arch.translate(),
                            &noreturn_seed_addrs,
                            &[],
                            &committed_entry_seeds,
                            &merged.fde_interior_entries,
                            &plan,
                            self.arm_frames.as_ref(),
                            observer,
                        );
                        self.seeded.walked = walked.unwrap_or_default();
                        kuna_analysis::listing::kuna_seedflow::merge_spans(&mut self.seeded.walked);
                        if profile_request.is_some() {
                            let report = rust_report.unwrap_or_else(|| RustProfileReport::unavailable_for(&bytes));
                            if apply_rust_names {
                                let profile = report.report.as_ref().ok_or_else(|| KunaError::lowlevel(
                                    report.error.as_deref().unwrap_or("Rust signature profile is unavailable")))?;
                                let mut names = kuna_analysis::pass::AnalysisOutput::default();
                                names.fid_names = profile.agreed_names().map_err(KunaError::lowlevel)?;
                                names.sanitize_names(kuna_decomp::kuna_symbolnamechars::symbolnamechars_mode());
                                merged.merge(names);
                            }
                            self.rust_profile_report = Some(report);
                        }
                        if !merged.ppc32_pc_bodies.is_empty() {
                            pc_roots.extend_from_slice(&merged.entries);
                        }
                        for (id, mut out) in consumer_out {
                            if let Some(record) = out.arm_frames.take() {
                                self.arm_frames = Some(record);
                            }
                            if analysis_pass_enabled(self.arch(), id) {
                                if !merged.ppc32_pc_bodies.is_empty() && !matches!(id, "funcdisc_recursive" | "fast_funcdisc") {
                                    pc_roots.extend_from_slice(&out.entries);
                                }
                                merged.merge(out);
                            }
                        }
                    }
                    // Deferred scalar/operand reference-markup pass, gated on the
                    // operand_refs flag (the kuna analog of Ghidra's
                    // ScalarOperandAnalyzer). Independent of the Listing tier — it
                    // does its own linear decode (the Listing never populates the
                    // data references it needs). Its facts go through the existing
                    // string/readonly commit arms.
                    if want_operand_refs {
                        let out =
                            kuna_analysis::passes::run_operand_refs(&bytes, self.arch());
                        merged.merge(out);
                    } else if want_wide32_alone {
                        merged.merge(kuna_analysis::passes::run_wide_strings32(
                            &bytes,
                            self.arch(),
                        ));
                    }
                    // (kuna `crtnames`) Without a Listing the load-time entries are
                    // the functions there are.
                    if !want_listing && !want_fast_funcdisc && self.arch().analysis_crtnames {
                        let entries = merged.entries.iter().copied()
                            .chain(self.function_entries().map(|(_, addr)| addr.get_offset()))
                            .collect();
                        merged.merge(kuna_analysis::passes::run_crt_names(&bytes, self.arch(), entries));
                    }
                    if !merged.crt_names.is_empty() || merged.fid_names.iter().any(|m| m.by_signature) {
                        zero_size_data_names =
                            kuna_analysis::flirt::kuna_elf_data_names::zero_size_data_names(&bytes);
                    }
            }
        } else {
            // Both deferred passes off: drop the stash (no deferred build).
            self.analysis_image = None;
        }
        // (kuna, `fdeinterior` / `pdatainterior`) Reject every discovered entry
        // that falls strictly inside a single-function body the image itself
        // describes — an `.eh_frame` FDE on ELF, a `.pdata` `RUNTIME_FUNCTION` on
        // PE. Applied HERE, on the fully merged set, so it covers the deferred
        // Listing consumers (`aif`'s gap starts) as well as the load-time oracles
        // (`eh_frame_full`'s landing pads, the prologue patterns). `fde_bodies` is
        // empty unless a gate let one of those passes through above, so `off` is a
        // byte-identical no-op; a Go `pclntab` pass fills the same channel (its
        // `functab` is the linker's own extent for every function), so the merged
        // list is normalized here before the lookup, which expects sorted disjoint
        // ranges.
        let mut fde_bodies = std::mem::take(&mut merged.fde_bodies);
        fde_bodies.sort_unstable();
        kuna_analysis::entry::kuna_fdeinterior::suppress_interior_entries(
            &mut merged.entries,
            &fde_bodies,
        );
        if !merged.ppc32_pc_bodies.is_empty() {
            pc_roots.extend(merged.entries.iter().copied().filter(|addr| {
                merged.ppc32_pc_calls.binary_search_by_key(addr, |call| call.0).is_err()
            }));
            pc_roots.extend(merged.symbols.iter().filter(|sym| {
                sym.kind == kuna_analysis::pass::SymKind::Function
            }).map(|sym| sym.addr));
            pc_roots.extend_from_slice(&merged.fde_interior_entries);
            pc_roots.sort_unstable();
            merged.ppc32_pc_bodies.retain(|&(lo, hi)| {
                let i = pc_roots.partition_point(|&entry| entry <= lo);
                pc_roots.get(i).is_none_or(|&entry| entry >= hi)
            });
            exclude_covered_symbols(&mut merged.ppc32_pc_bodies, &fde_bodies);
        }
        self.arch_mut().kuna_function_bodies = fde_bodies;
        self.ppc32_pc_symbols = std::mem::take(&mut merged.ppc32_pc_bodies);
        let active = self.ppc32_pc_symbols.iter().copied().filter(|&(lo, hi)| {
            self.declared_entries.range(lo + 1..hi).next().is_none()
                && self.ppc32_pc_mappings.range(lo + 1..hi).next().is_none()
        }).collect();
        self.arch_mut().kuna_ppc32_pc_bodies = active;
        self.arch_mut().kuna_ppc32_pc_calls = std::mem::take(&mut merged.ppc32_pc_calls);
        // (kuna, `coldentry`) The FDE-interior entries a multi-entry `.cold`
        // fragment is jumped into at, added past the suppression above.
        let cold_entries = std::mem::take(&mut merged.fde_interior_entries);
        merged.entries.extend(cold_entries);
        // (kuna, `pdbinterior`) The same rejection inside PDB procedures, on its own
        // terms: see `suppress_pdb_interior_entries`.
        suppress_pdb_interior_entries(self.arch(), &code_space, &mut merged);
        // (kuna, issue #1971) `--boundaries`: no discovered entry inside a caller's
        // exact range, and under `--strict-boundaries` none outside them either.
        self.drop_discovered_by_boundaries(&mut merged.entries);
        merged.context_paints.extend(input_context_paints);
        merged.context_paints.extend(raw_mode_paints);
        self.fid_databases = std::mem::take(&mut merged.fid_databases);
        let committed = commit_analysis_output(self, &code_space, merged, zero_size_data_names);
        self.stash_float_scan();
        if let Some(pending) = android_calls {
            if committed.is_ok() {
                let facts = pending.finish(self.arch());
                self.arch_mut().android_calls = Rc::new(facts);
            }
        }
        committed
    }

    /// (kuna `floatglobals`) Hand the engine what the whole-program float-global
    /// scan reads -- the image's sections and every function entry -- so the
    /// first function that asks can take it (`decompile_step`).
    fn stash_float_scan(&mut self) {
        let mut sections = self.sections();
        if sections.is_empty() {
            sections = self.segments();
        }
        if sections.is_empty() {
            return;
        }
        let mut seeds: Vec<u64> = self
            .symbols
            .iter()
            .filter(|s| s.addr.get_space().is_some())
            .map(|s| self.thumb_normalized(s.addr.get_offset()))
            .collect();
        seeds.sort_unstable();
        seeds.dedup();
        self.arch_mut().kuna_float_scan =
            Some(Rc::new(kuna_decomp::kuna_floatglobals::FloatScan { sections, seeds }));
    }
}

/// (kuna, `pdbinterior`) Reject the discovered entries inside `merged.pdb_bodies`
/// that the procedure's own function decodes.
///
/// A procedure counts only when its start is a function this commit keeps: an
/// entry that survived the FDE/`.pdata` suppression, a function symbol an enabled
/// pass emits, or a function already in the symbol table. The walk from that start
/// decodes through `arch`'s translator and does not fall through a call the
/// decompiler will treat as no-return: a no-return fact this commit applies, a
/// function already flagged no-return, or (under `noreturn_known`) a callee
/// whose name is on the known no-return list.
fn suppress_pdb_interior_entries(
    arch: &Architecture,
    code_space: &Rc<AddrSpace>,
    merged: &mut kuna_analysis::pass::AnalysisOutput,
) {
    use kuna_decomp::kuna_noreturn_externmatch::is_known_noreturn_name;

    let bodies = std::mem::take(&mut merged.pdb_bodies);
    if bodies.is_empty() {
        return;
    }
    let cpp_symbols: &[kuna_analysis::pass::SymFact] = &merged.cpp_dwarf.symbols;
    let mut named: Vec<(u64, String)> = merged
        .symbols
        .iter()
        .chain(cpp_symbols)
        .filter(|s| s.kind == kuna_analysis::pass::SymKind::Function)
        .map(|s| (s.addr, s.name.clone()))
        .collect();
    named.sort_unstable();
    let mut noreturn: Vec<u64> =
        merged.noreturn.iter().map(|f| f.addr).filter(|&a| a != 0).collect();
    noreturn.sort_unstable();
    let at = |vma: u64| Address::new(Rc::clone(code_space), vma);
    let names_at = |vma: u64| {
        let lo = named.partition_point(|(a, _)| *a < vma);
        named[lo..].iter().take_while(move |(a, _)| *a == vma).map(|(_, n)| n.as_str())
    };
    let is_function = |start: u64| {
        names_at(start).next().is_some()
            || arch.symboltab.find_function_across_scopes(&at(start)).is_some()
    };
    let no_return = |target: u64| {
        noreturn.binary_search(&target).is_ok()
            || arch.symboltab.function_is_no_return_across_scopes(&at(target))
            || (arch.analysis_noreturn_known
                && !merged.returning_names.contains(&target)
                && (names_at(target).any(is_known_noreturn_name)
                    || arch
                        .symboltab
                        .function_display_name_across_scopes(&at(target))
                        .is_some_and(|n| is_known_noreturn_name(&n))))
    };
    let decode = |vma: u64| {
        let insn = kuna_analysis::listing::decode::decode_one(
            arch.translate(),
            vma,
            code_space,
            false,
            false,
        )
        .ok()?;
        let classified = kuna_analysis::listing::classify::classify(&insn.ops, vma, insn.len);
        let fall_through = classified.fall_through;
        let is_call = classified.flow.is_call;
        let (calls, jumps) = classified.into_calls_and_branches();
        Some(kuna_analysis::pdb::kuna_pdbinterior::InsnFlow {
            len: insn.len,
            fall_through,
            jumps,
            calls,
            is_call,
        })
    };
    kuna_analysis::pdb::kuna_pdbinterior::suppress_owned_interior_entries(
        &mut merged.entries,
        &bodies,
        is_function,
        no_return,
        decode,
    );
}

/// The model of a C runtime function where the image's default convention leaves
/// the cleanup to each callee (`x86win.cspec`'s `__stdcall`): `__cdecl`.
fn c_runtime_model(arch: &Architecture) -> Option<Rc<kuna_decomp::fspec::ProtoModel>> {
    use kuna_decomp::fspec::EXTRAPOP_UNKNOWN;
    arch.default_fp().filter(|m| m.get_extra_pop() == EXTRAPOP_UNKNOWN)?;
    arch.get_model("__cdecl")
        .filter(|m| m.get_alias_parent().is_none() && m.get_extra_pop() != EXTRAPOP_UNKNOWN)
        .cloned()
}

/// Tag the function `sid` with the cspec or kuna call-fixup whose `<target>`
/// matches `name`, unless it already carries one.
fn install_named_call_fixup(
    arch: &mut Architecture,
    sid: kuna_decomp::database::SymbolId,
    name: &str,
) {
    let map = kuna_analysis::callfixup::target_fixup_map(arch);
    let Some(fixup_name) = kuna_analysis::callfixup::call_fixup_name_for_function(name, &map)
    else {
        return;
    };
    let injectid = arch
        .pcodeinjectlib
        .base
        .get_payload_id(kuna_decomp::pcodeinject::CALLFIXUP_TYPE, fixup_name.as_bytes());
    if injectid < 0 || arch.symboltab.function_inject_id_for_symbol(sid) >= 0 {
        return;
    }
    arch.symboltab.set_function_inject_id(sid, injectid);
}

fn exclude_covered_symbols(symbols: &mut Vec<(u64, u64)>, fde_bodies: &[(u64, u64)]) {
    // Several providers can supply nested extents. A shorter ELF frame
    // cannot end an enclosing Go range. Keep the furthest end seen.
    let mut providers = fde_bodies.iter().copied().peekable();
    let mut covered = 0;
    symbols.retain(|&(lo, hi)| {
        while let Some((_, end)) = providers.next_if(|&(start, _)| start < hi) {
            covered = covered.max(end);
        }
        covered <= lo
    });
}

/// (kuna) Read a `kuna_analysis` pass's per-run enable flag off the
/// [`Architecture`] by the pass's `AnalysisPass::id`. An unknown id defaults to
/// enabled (a new pass with no registered gate still runs — fail-open, additive).
fn analysis_pass_enabled(arch: &Architecture, pass_id: &str) -> bool {
    match pass_id {
        "armframes" => arch.analysis_listing && arch.analysis_funcstart_patterns && arch.analysis_armframes,
        "noreturn_known" => arch.analysis_noreturn_known,
        "gonoreturn" => arch.analysis_noreturn_known,
        // (kuna) PE/Mach-O import-slot call binding — typed-slot `externref`
        // paint plus PE-only Win32 no-return names, committed only when enabled.
        // Metadata alone has no output effect; the live flow option gates its use.
        "ppc32_pic_slots" => true,
        // (kuna) ARM32 literal-pool extents: a fact of the Listing, consumed at
        // flow time only when `funcboundflow` is on, which may be set after the
        // commit; so the fact is always parked.
        "poolextents" => true,
        // (kuna) ELF GOT data imports: the slot names + externref paint exist only
        // to let `importdata` render a read through the slot, so they share its gate.
        "elfgotimports" => arch.import_data,
        "machodataslots" => arch.import_data,
        // (kuna) The measured libc signature extension — the ~200 prototypes the
        // 27-entry base table does not carry, seeded onto IMPORTED names only. The
        // facts are computed at LOAD and COMMITTED only when this gate is on, so
        // `off` renders exactly what the base table alone renders.
        "libgccsigs" => arch.analysis_libgccsigs,
        // (kuna) The LOAD-TIME format-string resolver — a Listing consumer whose
        // per-call-site overrides are computed at the deferred commit point and
        // applied only when the gate asks for the static half (`static` on x86,
        // `full` everywhere).
        "formatstring" => arch.analysis_formatstring.resolves_at_load(&arch.archid),
        // (kuna) The built-in Win32 API signatures — the Windows half of the
        // `.gdt` stand-in, seeded onto IMPORTED API names only and keyed by entry
        // address. Facts computed at LOAD, COMMITTED only when this gate is on, so
        // `off` renders exactly what no Win32 prototype at all renders.
        "strings" => arch.analysis_strings,
        // (kuna `fatstr`) The Rust `&str`-record string pass — gated on the SAME
        // option mode the engine's (ptr,len) literal rule reads, so one option
        // governs both recognizers; `off` (0) drops the bounded facts here.
        "fatstrrecords" => arch.fat_str != 0,
        "panicloc" => arch.analysis_panicloc,
        "entry_disc" => arch.analysis_entry_disc,
        // (kuna) `.eh_frame` LSDA landing-pad discovery (GccExceptionAnalyzer) — a
        // standalone stashed pass whose facts (the exception landing pads) are
        // computed at LOAD but COMMITTED only when this gate is on. Default-off
        // (output-changing: adds entries), so a default run never commits them and
        // the discovery set is byte-identical to FDE-pcBegin-only.
        "eh_frame_full" => arch.analysis_eh_frame_full,
        // (kuna) Mach-O `__unwind_info` function-start discovery — facts computed
        // at LOAD, COMMITTED only when this gate is on. Default-off (output-
        // changing: adds entries), so a default run is byte-identical and an image
        // carrying `LC_FUNCTION_STARTS` gains nothing (the starts are a subset).
        "unwindstarts" => arch.analysis_unwindstarts,
        // (kuna) PE CRT entry-function prototype recovery — a standalone stashed pass
        // whose one prototype is computed at LOAD but COMMITTED only when this gate
        // is on. Default-ON; off renders the `void(void)` form exactly.
        // (kuna) Mach-O `LC_MAIN` entry naming + prototype — a standalone stashed
        // pass whose one name and one prototype are computed at LOAD but COMMITTED
        // only when this gate is on. Default-ON; off renders the `sub_<addr>` /
        // `void(void)` form exactly.
        // (kuna) PE user-entry naming — a standalone stashed pass whose one entry
        // and one name are computed at LOAD but COMMITTED only when this gate is
        // on. Default-ON; off restores the `sub_<addr>` inventory exactly.
        // (kuna) non-PIE ARM crt1 `_start`->`main` recovery — a standalone stashed
        // pass whose one entry and one name are computed at LOAD but COMMITTED only
        // when this gate is on. Default-ON; off restores the previous inventory.
        // (kuna) ELF libc-start `main` naming + prototype — a standalone stashed
        // pass whose one name and one prototype are computed at LOAD but
        // COMMITTED only when this gate is on. Default-ON; off restores the
        // `sub_<addr>` / width-only form exactly.
        "elfmain" => arch.analysis_elfmain,
        // (kuna) `.eh_frame` FDE-interior entry suppression — the pass reports the
        // single-function FDE bodies and the commit rejects any discovered entry
        // strictly inside one. Default-ON; with the gate off the fact stream is
        // dropped here and the discovery set is exactly what it was before.
        // (kuna) PDB-procedure-interior entry suppression — the extents come out of
        // the `.pdb`, so switching `pdb` off withdraws them too.
        "pdbinterior" => arch.analysis_pdb,
        // (kuna) The widened Cortex-M vector-table oracle — a standalone stashed
        // pass whose handler seeds + Thumb region paint are computed at LOAD but
        // COMMITTED only when this gate is on. Default-off (output-changing: adds
        // entries), so a default run never commits them and the discovery set is
        // byte-identical to the shipped (e_entry-matching) signature.
        "cortexmvectors" => arch.analysis_cortexmvectors,
        "ptrentry" => arch.analysis_ptrentry,
        // (kuna) ARM literal-pool inference — the additive pool-end entries are
        // emitted under this id so the commit gate mirrors the pre-invocation check
        // in `run_listing_consumers`. The subtractive half rides the `aif` stream it
        // filters, which the `aif` arm above already gates.
        "poolentry" => arch.analysis_poolentry,
        // (kuna) The full byte-pattern function-start pass — default-OFF
        // (output-changing). The `_ => true` fail-open below would otherwise run it
        // by default, so this explicit arm reading the (default-false)
        // `analysis_funcstart_patterns` flag is load-bearing for the default-off
        // contract.
        "funcstart_patterns" => arch.analysis_funcstart_patterns,
        // (kuna) The recursive-descent discovery commit — promotes the Listing walk's
        // followed CALL targets to functions. Coupled to the same flag as the prologue
        // seeds that feed it (default-OFF; DIV-20 turns it on for non-x86-64 on the
        // decompile-all surface). x86-64 keeps it off ⇒ byte-identical there.
        "funcdisc_recursive" => arch.analysis_funcstart_patterns,
        // (kuna `armfuncmode`) An explicit `--isa` states the mode of the whole
        // image, so the symbol-derived A32 extents yield to it.
        "armfuncmode" => !arch.input_arm_isa_override,
        // (kuna) The entry-reachable Thumb context walk. Its paints are computed at
        // the commit (after byte overlays) and stashed under this id, so the gate
        // here is the defensive half of the check that decides whether it runs.
        "dwarf" => arch.analysis_dwarf,
        // (kuna `cppsig`) The whole-pass gate; WHICH certainty tier survives is a
        // second decision, made on the mode in `commit_analysis_output`.
        "cppsig" => arch.analysis_cppsig.enabled(),
        // Explicit (NOT the fail-open `_ => true` default): the source-line pass is
        // default-OFF (it changes the output), so it must be registered here to be
        // gated by the `analysis_dwarf_lines` flag rather than running by default.
        "dwarf_lines" => arch.analysis_dwarf_lines,
        "cvftrace" => arch.analysis_cvftrace,
        "cvftrace_lines" => arch.analysis_cvftrace_lines,
        "addrtable" => arch.analysis_addrtable,
        "operand_refs" => arch.analysis_operand_refs,
        "listing" => arch.analysis_listing,
        "fast_funcdisc" => arch.analysis_fast_funcdisc,
        "noreturn_disc" => arch.analysis_noreturn_disc,
        // (kuna, GH-312) The positive-evidence-only tally has no fact stream of its
        // own — it shapes which callees `noreturn_disc` concludes, which the arm
        // above already gates. Registered here so the fail-open `_ => true` never
        // silently re-enables a pass id that does not exist.
        "noreturn_propagate" => arch.analysis_noreturn_propagate,
        "fid" => arch.analysis_fid,
        "flirt" => arch.analysis_flirt,
        // (kuna) MSVC RTTI / vftable recovery — a standalone load-time pass whose
        // class-name + RTTI_* labels are computed at LOAD but COMMITTED only when
        // this gate is on. Default-OFF (output-changing: adds named data symbols),
        // PE-only (the pass + its passes_for registration both self-gate on PE), so
        // a default run / every non-PE binary commits nothing here.
        "rtti" => arch.analysis_rtti,
        // (kuna) MSVC vftables by shape: a PE-only Listing consumer, default-off.
        "vftableshape" => arch.analysis_vftableshape,
        "crtnames" => arch.analysis_crtnames,
        // (kuna, NOVEL) Itanium (GCC/Clang) RTTI + vtable recovery — the class
        // names, typeinfo/vtable labels and per-slot virtual-method names are
        // computed at LOAD but COMMITTED only when this gate is on. Default-OFF
        // (output-changing: adds named data + function symbols), ELF-only (the pass
        // + its passes_for registration both self-gate on ELF), so a default run /
        // every non-ELF binary commits nothing here.
        "itaniumrtti" => arch.analysis_itaniumrtti,
        "aif" => arch.analysis_aif.enabled(),
        // (kuna, GH-299) The AIF bracketed-candidate reject has no fact stream of
        // its own -- it shapes the `aif` accept list inside `run_aif`, which the
        // `aif` arm above already gates. Registered here so the fail-open
        // `_ => true` never silently re-enables a pass id that does not exist.
        // (kuna, GH-299) The AIF filler reject, shaping the `aif` accept list the
        // same way; registered for the same fail-open reason.
        // (kuna, GH-299) The AIF literal-pool slide, shaping the `aif` accept list
        // the same way; registered for the same fail-open reason.
        "aifpoolslide" => arch.analysis_aifpoolslide,
        // (kuna) Tail-call function-entry recovery — default-OFF (discovers more
        // functions, so it changes emitted C by construction). Listing consumer;
        // the live gate is the pre-invocation check in `run_listing_consumers`.
        "tailcallentry" => arch.analysis_tailcallentry,
        // (kuna) The entry after a sized function symbol; default-on Listing consumer.
        "sizedend" => arch.analysis_sizedend,
        "calltable" => arch.analysis_calltable,
        // (kuna) Stripped Mach-O stub naming from chained binds; default-on,
        // output-changing (names `sub_` stubs), so `off` really skips it.
        "stubbinds" => arch.analysis_stubbinds,
        // (kuna) Mach-O Objective-C metadata recovery — default-OFF (output-changing:
        // renames IMP functions + adds class/selector symbols). Registered here so it
        // is gated by `analysis_objc` rather than running by the fail-open default.
        "objc" => arch.analysis_objc,
        // (kuna) Swift runtime-metadata recovery — default-OFF (output-changing:
        // names stripped functions and descriptor records).
        "swiftmetadata" => arch.analysis_swiftmetadata,
        // (kuna) Mach-O `__cfstring` constant-string recovery — default-on,
        // output-changing (renders CFString constants as `CFSTR("...")` typed
        // `CFStringRef`). Registered here so `off` really skips it; `off`
        // renders the entry exactly as before.
        "cfstrings" => arch.analysis_cfstrings,
        "blobs" => arch.analysis_blobs,
        // (kuna) PE PDB metadata recovery — default-OFF (output-changing: renames
        // stripped functions to their real PDB names). PE-only + externally gated on
        // a fingerprint-matching `.pdb` (the `kuna_pdb_path` env var). Registered
        // here so it is gated by `analysis_pdb` rather than running by the fail-open
        // default.
        "pdb" => arch.analysis_pdb,
        // (kuna) `libctypes` has NO arm on purpose and reaches this fail-open
        // default. Its gate is the load-time `KUNA_LIBCTYPES` env bridge read
        // inside the pass itself, because the pass interns its named type shells
        // into the type factory as it builds the signatures, so `off` must not let
        // it run at all — which means an arm here would be at best redundant. It
        // would also be wrong: `clear architecture` + `load file` (what a two-pass
        // stage test does) rebuilds the Architecture with the constructor default,
        // so the flag would drop facts the env gate had correctly produced.
        _ => true,
    }
}

/// Every spelling of the canonical entries and of the loader aliases, keyed by
/// a hash of the name so one lookup is a binary search rather than a scan of
/// the whole inventory. A hash collision only adds a candidate the exact
/// comparison then drops, so answers keep the scan's order and content.
struct EntryNames {
    /// (name hash, canonical entry index), sorted.
    spelled: Vec<(u64, usize)>,
    /// (name hash, loader-alias entry vma), sorted.
    aliased: Vec<(u64, u64)>,
}

impl EntryNames {
    fn new(entries: &[FunctionEntry], loader_aliases: &BTreeMap<u64, Vec<String>>) -> Self {
        let mut spelled: Vec<(u64, usize)> = entries
            .iter()
            .enumerate()
            .flat_map(|(at, entry)| {
                std::iter::once(&entry.name)
                    .chain(&entry.aliases)
                    .map(move |name| (name_hash(name), at))
            })
            .collect();
        spelled.sort_unstable();
        spelled.dedup();
        let mut aliased: Vec<(u64, u64)> = loader_aliases
            .iter()
            .flat_map(|(&vma, names)| names.iter().map(move |name| (name_hash(name), vma)))
            .collect();
        aliased.sort_unstable();
        aliased.dedup();
        Self { spelled, aliased }
    }

    /// The indexes of the canonical entries `want` names, by reported name or
    /// by alias, in inventory order.
    fn spelled<'a>(
        &'a self,
        entries: &'a [FunctionEntry],
        want: &'a str,
    ) -> impl Iterator<Item = usize> + 'a {
        hashed(&self.spelled, want).filter(move |&at| {
            let entry = &entries[at];
            entry.name == want || entry.aliases.iter().any(|alias| alias == want)
        })
    }

    /// The entry addresses holding a loader alias spelled `want`, ascending.
    fn aliased<'a>(
        &'a self,
        loader_aliases: &'a BTreeMap<u64, Vec<String>>,
        want: &'a str,
    ) -> impl Iterator<Item = u64> + 'a {
        hashed(&self.aliased, want).filter(move |vma| {
            loader_aliases.get(vma).is_some_and(|names| names.iter().any(|name| name == want))
        })
    }
}

fn name_hash(name: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish()
}

fn hashed<'a, T: Copy>(index: &'a [(u64, T)], want: &str) -> impl Iterator<Item = T> + 'a {
    let hash = name_hash(want);
    let lo = index.partition_point(|&(key, _)| key < hash);
    let hi = lo + index[lo..].partition_point(|&(key, _)| key == hash);
    index[lo..hi].iter().map(|&(_, value)| value)
}

/// (kuna, issue #666) The name the image carries that a caller most likely meant
/// by `want`, or `None`.
///
/// One rule: the same identifier, differently decorated. A leading underscore is
/// an ABI decoration rather than part of the name (Mach-O's `_main`, a 32-bit
/// MSVC object's `_main`), so two spellings that agree once it is stripped are
/// one name. Deliberately not a general edit-distance guess — a near-miss that
/// is merely *similar* to what was asked is how a caller ends up reading the
/// wrong function.
fn nearest_spelling(entries: &[FunctionEntry], want: &str) -> Option<NameSuggestion> {
    let bare = want.trim_start_matches('_');
    if bare.is_empty() {
        return None;
    }
    entries.iter().find_map(|entry| {
        std::iter::once(&entry.name)
            .chain(entry.aliases.iter())
            .find(|name| name.trim_start_matches('_') == bare && name.as_str() != want)
            .map(|name| NameSuggestion {
                name: name.clone(),
                address: entry.addr.get_offset(),
            })
    })
}

/// (kuna, issue #666) How many entries carry a name the IMAGE supplied.
///
/// An engine placeholder (`sub_<addr>`) and a synthesized table name
/// (`_INIT_<i>`) are minted from the address and the container layout, so an
/// inventory of nothing else is a stripped image: no name can select in it, and
/// only an address can. Any other name means a by-name selector works here and
/// the one that was asked for is simply not among them.
fn named_entry_count(entries: &[FunctionEntry]) -> usize {
    entries
        .iter()
        .filter(|entry| {
            !is_generic_placeholder_name(&entry.name) && !is_structural_entry_name(&entry.name)
        })
        .count()
}

/// (kuna, RE-need `changing-namestyle-invalidates-discovered`) Every default
/// function name kuna's naming vocabularies would mint at `addr` — the angr
/// `sub_<addr>`, the upstream `func_<raw-addr>` and the ghidra-mode `FUN_%08x`.
///
/// One per [`kuna_decomp::database::KunaNameStyle`] arm, in the order
/// [`Architecture::name_function`] decides them, and rendered by the same three
/// functions it calls so a change to any spelling reaches both. Used to read a
/// placeholder name BACK to its address: `option namestyle` decides which of
/// these gets printed, and a selector must not depend on that choice.
fn minted_function_names(addr: &Address) -> [String; 3] {
    [
        kuna_decomp::database::ghidra_function_name(addr),
        kuna_decomp::database::kuna_function_name(addr),
        // Errors only on the fspec/iop spaces, which never hold a function; an
        // unrenderable address simply matches no name.
        kuna_decomp::printc::generic_function_name(addr).unwrap_or_default(),
    ]
}

/// Does the spelling resemble an engine placeholder? Signature renames
/// separately protect supplied names, even those with these prefixes.
fn is_generic_placeholder_name(name: &str) -> bool {
    name.starts_with("sub_")
        || name.starts_with("func_")
        || name.starts_with("FUN_")
        || name.starts_with("LAB_")
}

/// (kuna, issue #197) Is `name` a synthesized STRUCTURAL name rather than one the
/// binary actually carries?
///
/// `_INIT_<i>` / `_FINI_<i>` / `_DT_INIT` / `_DT_FINI` are minted by the entry
/// oracle for the ELF dynamic INIT/FINI tables (Ghidra `ElfProgramBuilder`'s
/// naming, threaded through `AnalysisOutput::entry_names`).  They say what the
/// table SLOT is, not what the function is called, so a real symbol at the same
/// address must outrank them — `fmt_arm`'s `0x4c0` reports
/// `__do_global_dtors_aux` with `_FINI_0` as an alias, not the reverse.
///
/// A recovered virtual method named by its VTABLE SLOT INDEX is the same kind of
/// name and is treated the same way ([`is_vtable_slot_name`]).
fn is_structural_entry_name(name: &str) -> bool {
    name == "_DT_INIT" || name == "_DT_FINI" || is_array_slot_name(name) || is_vtable_slot_name(name)
}

fn is_array_slot_name(name: &str) -> bool {
    name.strip_prefix("_INIT_")
        .or_else(|| name.strip_prefix("_FINI_"))
        .is_some_and(|i| !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit()))
}

/// Does the function-symbol fact `name` replace `existing`, the basename the same
/// scope already gives that address? Only a slot-index name gives way, and only to a
/// real one.
fn replaces_slot_name(name: &str, existing: &str) -> bool {
    let Some((scope, base)) = name.rsplit_once("::") else {
        return false;
    };
    is_vtable_slot_name(&format!("{scope}::{existing}"))
        && !is_vtable_slot_name(name)
        && !is_generic_placeholder_name(base)
}

/// (kuna, `pe-function-inventory-labels`) Is `name` a virtual method the RTTI passes
/// could only name by its vtable SLOT INDEX — `<Class>::vfunc_<i>` (MSVC `rtti` and
/// Itanium `itaniumrtti`), or `<Class>::vfunc_for_<Base>_<i>` for a slot of an Itanium
/// secondary sub-vtable?
///
/// Neither metadata graph records per-method names, only the class name, so the slot
/// index is all those passes have. That makes the name structural in exactly the sense
/// `_FINI_<i>` is: it says which SLOT the function occupies, not what the function is
/// called. A real method name recovered at the same address must therefore outrank it —
/// on a Windows PE the `std::basic_streambuf` thunks carry both, and the length
/// tie-break alone decided it, so `showmanyc` reported as `std::basic_stringbuf::vfunc_5`
/// while its one-byte-shorter neighbour `uflow` kept its real name.
///
/// The vtable DATA labels (`<Class>::vftable`, `<Class>_vtable`) never reach this
/// ranking; the trailing digit test excludes an unindexed `vfunc_for_<Base>` as well.
fn is_vtable_slot_name(name: &str) -> bool {
    let Some((class, slot)) = name.rsplit_once("::") else {
        return false;
    };
    if class.is_empty() {
        return false;
    }
    let Some(rest) = slot.strip_prefix("vfunc_") else {
        return false;
    };
    let index = rest.rsplit_once('_').map_or(rest, |(_, i)| i);
    !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit())
}

/// How far from a stated fact an entry name's origin is, smaller first, when
/// [`ConsoleProgram::function_entries_canonical`] picks which of an entry's
/// names to report: 0 for a name a source states (a symbol, an export, debug
/// information such as Go's `pclntab`, runtime metadata, a signature, a known
/// body, a declaration) or one with no recorded origin, 1 for a name the
/// analysis makes up (composed, or the Mach-O `LC_MAIN` convention), 2 for a
/// placeholder. So a stated name always beats a made-up one at the same entry,
/// whatever the two are spelled.
fn made_up_name(origin: Option<&NameOrigin>) -> u8 {
    match origin.map(|origin| origin.source) {
        Some(NameSource::Composed | NameSource::LcMainConvention) => 1,
        Some(NameSource::Placeholder) => 2,
        _ => 0,
    }
}

/// (kuna, issue #197) How informative is `name`?  Smaller sorts first when
/// [`ConsoleProgram::function_entries_canonical`] picks which of an entry's names
/// to report; the rest become aliases.  Ordered by decreasing importance:
///
/// 1. **Not an engine placeholder.**  `sub_`/`func_`/`FUN_`/`LAB_`
///    ([`is_generic_placeholder_name`]) carry no information beyond the address,
///    which the record already holds, so they always lose.
/// 2. **Not a synthesized structural name** ([`is_structural_entry_name`]).
/// 3. **No leading underscore.**  Where one function carries both a linker symbol
///    and a debug-info symbol, the underscore-prefixed one is the mangled/ABI
///    spelling: `macho_dwarf.o` has `_l0`+`first_byte` at `0x0` and `_main`+`main`
///    at `0x40`, and the reported mingw-PE pair is `_pre_c_init`+`pre_c_init`.
///    The unprefixed name is the one a reader wants.
/// 4. **Shorter**, then **lexicographic** — so the choice is total and stable
///    run to run rather than dependent on symbol-stream order.  This is a tie-break
///    between names of equal standing ONLY; a difference in kind must be caught by a
///    tier above it, or a one-character length accident decides the report.
fn entry_name_rank(name: &str) -> (bool, bool, bool, usize) {
    (
        is_generic_placeholder_name(name),
        is_structural_entry_name(name),
        name.starts_with('_'),
        name.len(),
    )
}

/// Build the marshaling [`IdRegistry`] the console bootstrap needs (the same
/// per-module id registration the `decompile_e2e` gate's `build_registry` does:
/// translate + sleigh-arch + loadimage-xml + option element ids).
fn build_registry() -> IdRegistry {
    let mut registry = IdRegistry::with_base_ids();
    register_translate_ids(&mut registry);
    register_sleigh_arch_ids(&mut registry);
    register_loadimage_xml_ids(&mut registry);
    register_option_elements(&mut registry);
    registry
}

/// Locate the SLEIGH specs root (C++ `SleighArchitecture::specpaths`).
///
/// The Python tools pass `-s <specs>` and set `SLEIGHHOME=<specs>`; the bin's
/// arg parser records the spec roots and hands them here.  The first existing
/// root wins (mirroring the C++ `scanForSleighDirectories` over the recorded
/// roots).  A root may also be a tree held in memory
/// ([`kuna_decomp::kuna_memoryspecs::MemorySpecs`]).
fn scan_language_database(spec_roots: &[impl IntoSpecRoot], registry: &IdRegistry) -> KunaResult<LanguageDatabase> {
    let roots: Vec<SpecRoot> = spec_roots.iter().map(IntoSpecRoot::to_spec_root).collect();
    let key: Option<Vec<std::path::PathBuf>> = roots
        .iter()
        .map(|root| match root {
            SpecRoot::Dir(path) => Some(path.clone()),
            SpecRoot::Memory(_) => None,
        })
        .collect();
    let reused = |key: &[std::path::PathBuf]| {
        let scans = REUSED_SCANS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        scans.as_ref()?.iter().find(|(k, _)| k == key).map(|(_, db)| db.clone())
    };
    if let Some(db) = key.as_deref().and_then(reused) {
        return Ok(db);
    }
    let mut db = LanguageDatabase::new();
    for root in &roots {
        db.add_spec_root(root);
    }
    db.get_descriptions(registry)?;
    if let Some(key) = key {
        let mut scans = REUSED_SCANS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(scans) = scans.as_mut() {
            scans.push((key, db.clone()));
        }
    }
    Ok(db)
}

type ReusedScans = Vec<(Vec<std::path::PathBuf>, LanguageDatabase)>;

static REUSED_SCANS: std::sync::Mutex<Option<ReusedScans>> = std::sync::Mutex::new(None);

/// From now on, reuse spec work across the bootstraps of this process: each
/// set of on-disk spec roots is scanned once, and every later bootstrap over
/// the same roots gets a copy of that scan; and each `.sla` a thread decodes
/// twice is kept, so later translators from it are copies of the decoded form
/// ([`kuna_sleigh::kuna_slacache`]). For runners whose spec trees cannot change
/// while they run and that build many architectures, such as the datatest
/// harness. A kept `.sla` costs about as much memory as one translator.
pub fn reuse_specs() {
    kuna_sleigh::kuna_slacache::enable();
    REUSED_SCANS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(Vec::new);
}

/// Scan `spec_roots` into a [`LanguageDatabase`] once, for [`Bootstrap`]s to
/// share. A bootstrap over spec roots scans them again at each load: it lists
/// their `.ldefs` and parses every one, whichever language the image needs. A
/// bootstrap over the database builds what the same bootstrap over the roots
/// builds.
///
/// A bootstrap only reads the database, and the database is `Send + Sync`, so
/// threads may share one (behind an `Arc` or a `&'static`) and load images at
/// once. It holds the language descriptions and the roots, not the `.sla`,
/// `.pspec` and `.cspec` contents, which each bootstrap reads and decodes for
/// its own language.
pub fn language_database(spec_roots: &[impl IntoSpecRoot]) -> KunaResult<LanguageDatabase> {
    scan_language_database(spec_roots, &build_registry())
}

pub(crate) use languages::Languages;

mod languages {
    use super::*;

    /// Where a bootstrap finds its languages: spec roots it scans when it
    /// first needs a language, or a database a caller scanned once. Public in
    /// a private module, so [`crate::engine::LanguageSource`] can name it as a
    /// supertrait that callers cannot implement.
    pub trait Languages {
        fn database(&self, registry: &IdRegistry) -> KunaResult<Cow<'_, LanguageDatabase>>;
    }

    impl<R: IntoSpecRoot> Languages for [R] {
        fn database(&self, registry: &IdRegistry) -> KunaResult<Cow<'_, LanguageDatabase>> {
            scan_language_database(self, registry).map(Cow::Owned)
        }
    }

    impl<R: IntoSpecRoot, const N: usize> Languages for [R; N] {
        fn database(&self, registry: &IdRegistry) -> KunaResult<Cow<'_, LanguageDatabase>> {
            self.as_slice().database(registry)
        }
    }

    impl<R: IntoSpecRoot> Languages for Vec<R> {
        fn database(&self, registry: &IdRegistry) -> KunaResult<Cow<'_, LanguageDatabase>> {
            self.as_slice().database(registry)
        }
    }

    impl Languages for LanguageDatabase {
        fn database(&self, _registry: &IdRegistry) -> KunaResult<Cow<'_, LanguageDatabase>> {
            Ok(Cow::Borrowed(self))
        }
    }
}

/// Find the `<binaryimage>` element inside a parsed document root (which may be a
/// bare `<binaryimage>` or a `<decompilertest>` wrapping one).
fn find_binaryimage(root: &Rc<Element>) -> Option<Rc<Element>> {
    if root.get_name() == "binaryimage" {
        return Some(Rc::clone(root));
    }
    for c in root.get_children() {
        if let Some(found) = find_binaryimage(c) {
            return Some(found);
        }
    }
    None
}

/// Read an attribute as a `String` (lossy ASCII), `None` if absent.
fn attr(el: &Element, name: &str) -> Option<String> {
    el.get_attribute_value(name).ok().map(|b| String::from_utf8_lossy(b).into_owned())
}

/// Run the spec-file resolution, translator build, and `Architecture::init`
/// tail on an already-language-resolved [`SleighArchitecture`] — the chain both
/// the XML and ELF frontends share (C++ `buildSpecFile` → `buildTranslator` →
/// `buildTypegrp`/`buildCoreTypes`/`buildAction`/…).
///
/// The caller must have set `archid` + resolved the language index first; this
/// reads the `.sla`/`.cspec`/`.pspec`, builds the translator (with a [`NullLoad`]
/// placeholder image the caller replaces after open), installs the register
/// lookup, and runs `init_post_engine`.  It deliberately does **not** open or
/// attach the loader — that is the frontend's `postSpecFile` job (the XML path
/// opens the `<binaryimage>`; the ELF path attaches the default code space).
fn build_engine_and_init(sleigh: &mut SleighArchitecture, db: &LanguageDatabase) -> KunaResult<()> {
    // buildSpecFile -> the resolved .sla; buildTranslator (decode the .sla).
    let specs = sleigh.build_spec_file(db)?;
    let resolved_sla = specs
        .slafile
        .ok_or_else(|| KunaError::lowlevel("build_spec_file resolved no .sla"))?;
    let sla = db.read_spec(&resolved_sla)
        .map_err(|e| KunaError::lowlevel(format!("read sla {resolved_sla}: {e}")))?;

    // The loader is handed to the translator as a dummy first; the real opened
    // image replaces it after init (mirrors corpus_bootstrap.rs / the e2e gate).
    sleigh.build_translator(Box::new(NullLoad), &sla)?;

    // Apply the active language's `.ldefs` `<truncate_space>` records (C++
    // `Architecture::restoreFromSpec` -> `SleighArchitecture::modifySpaces`,
    // architecture.cc:631).  This shrinks an address space's addr size before the
    // type factory reads `getDefaultDataSpace()->getAddrSize()` for the default
    // pointer width — e.g. PowerPC:BE:32:e500 truncates `ram` to 4 so a `void *`
    // is a 32-bit pointer even though the GPRs (and the space) are modeled 64-bit.
    {
        let langindex = sleigh.language_index();
        let arch = sleigh
            .base_mut()
            .ok_or_else(|| KunaError::lowlevel("no Architecture base after build_translator"))?;
        db.modify_spaces(langindex, arch.manage())?;
        // (kuna) The same records, kept as data: rebuilding a decode-equivalent
        // engine elsewhere means applying them there too
        // (`kuna_decodekit::EngineRecipe`).
        arch.set_decode_truncations(db.truncations(langindex));
        arch.set_language_families(kuna_decomp::kuna_langfamily::families(db));
        let requested = arch.archid.rsplit_once(':').map_or(arch.archid.as_str(), |(_, id)| id);
        let compiler = db.descriptions()[langindex as usize].get_compiler(requested);
        arch.set_compiler_spec_id(compiler.get_id());
    }

    // Hand the resolved compiler-spec (`.cspec`) XML to the architecture so
    // `build_default_proto` can decode the real `<default_proto>` input/output
    // parameter lists (the C++ `parseCompilerConfig` reads the cspec here).
    // A read failure is non-fatal: the architecture falls back to the name-only
    // default model (proto recovery simply won't fire).
    if !specs.compilerfile.is_empty() {
        if let Ok(cspec) = db.read_spec(&specs.compilerfile) {
            sleigh
                .base_mut()
                .ok_or_else(|| KunaError::lowlevel("no Architecture base after build_translator"))?
                .set_cspec_xml(cspec.into_owned());
        }
    }

    // Hand the resolved processor-spec (`.pspec`) XML to the architecture so
    // `parse_processor_config` (run inside `init_post_engine`) can apply the
    // `<context_data>` `<context_set>` paints (the C++ `parseProcessorConfig`
    // reads the pspec here).  This is what selects the SLEIGH disassembly mode:
    // without it x86-64 lifts as 16-bit real mode.  A read failure is non-fatal
    // (the engine keeps the zero-default context).
    if !specs.processorfile.is_empty() {
        if let Ok(pspec) = db.read_spec(&specs.processorfile) {
            sleigh
                .base_mut()
                .ok_or_else(|| KunaError::lowlevel("no Architecture base after build_translator"))?
                .set_pspec_xml(pspec.into_owned());
        }
    }

    // Install the register-name lookup on the engine's manager (the C++
    // `AddrSpace::trans` back-pointer) while the engine is still the sole owner
    // of the manager — before `init_post_engine`'s `parse_processor_config`
    // resolves the pspec `<tracked_set>` register names (e.g. `DF`).
    sleigh
        .base_mut()
        .ok_or_else(|| KunaError::lowlevel("no Architecture base after build_translator"))?
        .translate_mut()
        .as_sleigh_mut()
        .expect("install_register_lookup: standalone Sleigh engine")
        .install_register_lookup()?;

    // The tail of Architecture::init (buildTypegrp/buildCoreTypes/buildAction/…).
    sleigh
        .base_mut()
        .ok_or_else(|| KunaError::lowlevel("no Architecture base after build_translator"))?
        .init_post_engine()?;
    Ok(())
}

/// Bootstrap a [`ConsoleProgram`] from a `<binaryimage>` element + arch id,
/// against the SLEIGH specs at `spec_roots` (C++ `IfcLoadFile`'s
/// `buildArchitecture` + `conf->init(store)`).
///
/// This is the faithful console body of C++ `IfcLoadFile::execute` reduced to the
/// kuna XML engine backend: build the loader from the `<binaryimage>`, resolve
/// the language, build the spec file, build the translator, run
/// `init_post_engine` (the tail of `Architecture::init`), open the image, hand it
/// to the engine, then read the loader symbols.  Errors carry the C++ failure
/// message so the console's `Could not create architecture` path is faithful.
pub fn bootstrap_program(
    binaryimage: Rc<Element>,
    arch_id: &str,
    spec_roots: &[String],
) -> KunaResult<ConsoleProgram> {
    Bootstrap::new(spec_roots).xml_image(binaryimage, arch_id)
}

/// The XML bootstrap behind [`bootstrap_program`].
pub(crate) fn bootstrap_xml_image(
    binaryimage: Rc<Element>,
    arch_id: &str,
    languages: &(impl Languages + ?Sized),
) -> KunaResult<ConsoleProgram> {
    let registry = build_registry();

    // capa->buildArchitecture(filename,target,...)
    let capability = XmlArchitectureCapability::new();
    let mut arch = capability.build_architecture("loadfile", "");

    // XmlArchitecture::buildLoader (find the <binaryimage>, wrap in LoadImageXml).
    arch.build_loader(Rc::clone(&binaryimage))?;

    // collectSpecFiles + resolveArchitecture (language-id normalization/index).
    let db = languages.database(&registry)?;
    arch.sleigh_mut().set_archid(arch_id);
    arch.sleigh_mut().resolve_architecture(&db, arch_id)?;
    if arch.sleigh().language_index() < 0 {
        return Err(KunaError::lowlevel(format!(
            "No sleigh specification for architecture {arch_id}"
        )));
    }

    // buildSpecFile -> buildTranslator -> the Architecture::init tail (shared
    // by both the XML and ELF frontends).
    build_engine_and_init(arch.sleigh_mut(), &db)?;

    // postSpecFile: open the corpus image against the engine spaces.
    let manager_ptr: *const AddrSpaceManager = arch.sleigh().base().unwrap().manage();
    // SAFETY: the manager lives inside `arch` and outlives the open() call; the
    // borrow is released before any &mut use of `arch` (same shape as the e2e
    // gate / corpus_bootstrap.rs).
    arch.open_image(unsafe { &*manager_ptr }, &registry)?;

    // Read the loader symbols (the readLoaderSymbols hook) from the opened image
    // BEFORE handing it to the engine: the LoadImageXml exposes name+address.
    let symbols = read_loader_symbols(arch.loader());

    // C++ `Architecture::fillinReadOnlyFromLoader` (architecture.cc:1375), part of
    // the `Architecture::init` chain: query the load image for its read-only
    // address ranges and OR `Varnode::readonly` over them in the symbol table's
    // property map.  `setVarnodeProperties`/`queryProperties` then paints the
    // `readonly` flag on varnodes reading those ranges, which `ActionVarnodeProps`
    // folds into constants when `option readonly` is on (the float-cluster's
    // IEEE-754 literals live in read-only RAM).  Collected here, while the opened
    // `LoadImageXml` is still in hand, then applied to the symboltab below.
    let readonly_ranges: Vec<(Address, Address)> = match arch.loader() {
        Some(loader) => loader_readonly_ranges(loader, arch.sleigh().base().unwrap().manage()),
        None => Vec::new(),
    };

    // Hand the opened loader to the engine (the C++ `loader` back-pointer the
    // decode reads on load_fill).
    let img = arch
        .take_loader()
        .ok_or_else(|| KunaError::lowlevel("loader vanished after open"))?;
    arch.sleigh_mut().base_mut().unwrap().set_loader(Box::new(img));

    // Apply the collected read-only ranges to the symbol table's property map
    // (C++ `symboltab->setPropertyRange(Varnode::readonly, *iter)`).
    if let Some(base) = arch.sleigh_mut().base_mut() {
        for (first, last_open) in &readonly_ranges {
            base.symboltab
                .set_property_range(kuna_decomp::varnode::varnode_flags::readonly, first, last_open);
        }
    }

    let description = arch.sleigh().base().unwrap().get_description().to_string();

    // Slice the XML leaf back to its `SleighArchitecture` (the XML-specific
    // loader/adjustvma machinery is spent; the engine owns the opened image).
    // The XML path runs no analysis tier, so no facts are stashed and the gated
    // commit at `read symbols` is a no-op (parity is structurally untouched).
    let mut prog = empty_program(arch.into_sleigh(), registry, ProgramContainer::Xml, description);
    let split_parts = xml_split_parts(&symbols);
    prog.record_loader_functions(&symbols, &split_parts);
    prog.symbols = SymbolStream::from_loader(symbols);
    // C++ `conf->readLoaderSymbols("::")` (testfunction.cc:160 / consolemain.cc:104):
    // install the binaryimage symbols as FunctionSymbols so a CALL to one resolves
    // to its callee name at flow-analysis time.
    prog.read_loader_symbols()?;
    Ok(prog)
}

/// Environment bridge for the CLI's explicit ARM decode-mode override.
pub const ARM_ISA_ENV: &str = "KUNA_ARM_ISA";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArmIsa {
    Arm,
    Thumb,
}

impl ArmIsa {
    pub fn parse(value: &str) -> Result<Option<Self>, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(None),
            "arm" => Ok(Some(Self::Arm)),
            "thumb" => Ok(Some(Self::Thumb)),
            _ => Err(format!(
                "invalid --isa value {value:?} (expected auto, arm, or thumb)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Arm => "arm",
            Self::Thumb => "thumb",
        }
    }

    fn context_value(self) -> u32 {
        match self {
            Self::Arm => 0,
            Self::Thumb => 1,
        }
    }
}

fn input_isa_paints_for_ranges(
    ranges: &[(u64, u64)],
    arch: &Architecture,
    arch_id: &str,
    isa: Option<ArmIsa>,
) -> KunaResult<Vec<kuna_analysis::pass::ContextPaint>> {
    let Some(isa) = isa else {
        return Ok(Vec::new());
    };
    if !is_arm32_language(arch_id) {
        return Err(KunaError::lowlevel(format!(
            "--isa {} requires a 32-bit ARM SLEIGH target (resolved {arch_id})",
            isa.as_str()
        )));
    }
    if !arch.with_context_db_mut(|db| db.get_variable(b"TMode").is_ok()) {
        return match isa {
            ArmIsa::Arm => Ok(Vec::new()),
            ArmIsa::Thumb => Err(KunaError::lowlevel(format!(
                "ARM SLEIGH target {arch_id} does not support Thumb decoding; select a Thumb-capable --target"
            ))),
        };
    }

    Ok(ranges
        .iter()
        .filter_map(|&(addr, size)| {
            if size == 0 {
                return None;
            }
            let end = addr.checked_add(size)?;
            Some(kuna_analysis::pass::ContextPaint {
                addr,
                end: Some(end),
                var: "TMode",
                value: isa.context_value(),
            })
        })
        .collect())
}

/// Resolve the loader's language id against the spec database and bring the
/// engine up on it. With no explicit target, a primary id whose compiler model
/// is not vendored (a PE's `:windows`) is retried once as the loader's
/// default-model fallback (§2.2): wrong calling-convention details beat no
/// decompile.
fn build_sleigh_for_loader(
    path: &str,
    target: &str,
    languages: &(impl Languages + ?Sized),
    registry: &IdRegistry,
    arch_type: &str,
    fallback_arch_id: Option<&[u8]>,
) -> KunaResult<SleighArchitecture> {
    let db = languages.database(registry)?;
    let mut sleigh = SleighArchitecture::new(path, target);
    sleigh.resolve_architecture(&db, arch_type)?;
    if sleigh.language_index() < 0 && target.is_empty() {
        if let Some(fallback) = fallback_arch_id {
            let fallback = String::from_utf8_lossy(fallback).into_owned();
            let mut retry = SleighArchitecture::new(path, "");
            retry.resolve_architecture(&db, &fallback)?;
            if retry.language_index() >= 0 {
                sleigh = retry;
            }
        }
    }
    if sleigh.language_index() < 0 {
        return Err(KunaError::lowlevel(format!(
            "No sleigh specification for architecture {arch_type}"
        )));
    }
    build_engine_and_init(&mut sleigh, &db)?;
    Ok(sleigh)
}

fn default_code_space(sleigh: &SleighArchitecture) -> KunaResult<Rc<AddrSpace>> {
    sleigh
        .base()
        .unwrap()
        .manage()
        .get_default_code_space()
        .map(Rc::clone)
        .ok_or_else(|| KunaError::lowlevel("no default code space after init"))
}

/// The loader's read-only ranges as `(first, last_open)` pairs, gathered while
/// the loader is still in hand (`Architecture::fillinReadOnlyFromLoader`).
fn loader_readonly_ranges(
    loader: &dyn LoadImage,
    manager: &AddrSpaceManager,
) -> Vec<(Address, Address)> {
    let mut ranges = kuna_base::address::RangeList::new();
    loader.get_readonly(&mut ranges);
    ranges
        .iter()
        .map(|range| (range.get_first_addr(), range.get_last_addr_open(manager)))
        .collect()
}

/// Paint the whole-image ARM decode mode `isa` over `ranges`, record whether the
/// caller stated it explicitly, and hand back the paints for the `input_isa`
/// stash so the commit can replay them over any later context fact.
fn install_input_isa(
    arch: &mut Architecture,
    arch_id: &str,
    code_space: &Rc<AddrSpace>,
    ranges: &[(u64, u64)],
    isa: Option<ArmIsa>,
    explicit: bool,
) -> KunaResult<Vec<kuna_analysis::pass::ContextPaint>> {
    let paints = input_isa_paints_for_ranges(ranges, arch, arch_id, isa)?;
    arch.input_arm_isa_override = explicit;
    for paint in &paints {
        let begin = Address::new(Rc::clone(code_space), paint.addr);
        let end = paint.end.map(|end| Address::new(Rc::clone(code_space), end));
        arch.with_context_db_mut(|db| match end {
            Some(end) => db.set_variable_region(paint.var.as_bytes(), &begin, &end, paint.value),
            None => db.set_variable(paint.var.as_bytes(), &begin, paint.value),
        })?;
    }
    Ok(paints)
}

fn input_isa_stash(
    paints: Vec<kuna_analysis::pass::ContextPaint>,
) -> Vec<(&'static str, kuna_analysis::pass::AnalysisOutput)> {
    if paints.is_empty() {
        return Vec::new();
    }
    let mut explicit = kuna_analysis::pass::AnalysisOutput::default();
    explicit.context_paints = paints;
    vec![("input_isa", explicit)]
}

/// (kuna) A relocatable object's import slots: the GOT entry of each undefined
/// weak symbol of a MIPS object, which the run-time loader fills. No pass
/// reports them, so they are stashed under the PE/Mach-O import-binding pass's
/// id (`peimportcall`) and committed with its facts. A linked image's slots
/// belong to its own passes and their options.
fn object_import_slot_stash(
    relocatable: bool,
    slots: &[(u64, u64)],
) -> Option<(&'static str, kuna_analysis::pass::AnalysisOutput)> {
    (relocatable && !slots.is_empty()).then(|| {
        let mut output = kuna_analysis::pass::AnalysisOutput::default();
        output.externref = slots.to_vec();
        ("peimportcall", output)
    })
}

/// A program with nothing loaded beyond the engine: every stash empty, every
/// declaration absent. Each bootstrap fills in what its loader supplies. An XML
/// or raw image runs at the base its caller states, so its code cannot move.
fn empty_program(
    mut arch: SleighArchitecture,
    registry: IdRegistry,
    container: ProgramContainer,
    description: String,
) -> ConsoleProgram {
    if matches!(container, ProgramContainer::Xml | ProgramContainer::Raw) {
        if let Some(base) = arch.base_mut() {
            base.runtime_code_relocation = false;
        }
    }
    ConsoleProgram {
        callwide: Default::default(),
        arch,
        registry,
        symbols: SymbolStream::default(),
        pending_synthetic_entries: Vec::new(),
        pending_entry_names: BTreeMap::new(),
        located: None,
        unrecorded_names: BTreeMap::new(),
        pending_table_names: BTreeMap::new(),
        raw_excluded_spans: Vec::new(),
        object_sections: Vec::new(),
        description,
        container,
        image_metadata: None,
        selected_fileset_entry: false,
        mode_symbols: Vec::new(),
        pending_analysis: Vec::new(),
        pending_entry_thumb: None,
        analysis_code_space: None,
        dwarf_locals: HashMap::new(),
        libctypes_glibc: false,
        libctypes_refused: false,
        libctypes_lp64_portable: false,
        libctypes_lp64_opaque: false,
        libctypes_bionic_aarch64: false,
        libc_platform: Default::default(),
        mips_library_vetoes: BTreeSet::new(),
        fid_databases: Vec::new(),
        rust_profile_request: None,
        rust_profile_apply: false,
        rust_profile_image_modified: false,
        rust_profile_report: None,
        analysis_image: None,
        arm_frames: None,
        cold_entries: None,
        loader_data_objects: Vec::new(),
        loader_data_lookup_names: Vec::new(),
        loader_data_spellings: Vec::new(),
        mz_evidence: None,
        flow_ends: None,
        data_name_aliases: HashMap::new(),
        declared_extents: BTreeMap::new(),
        declared_entries: BTreeSet::new(),
        ppc32_pc_symbols: Vec::new(),
        ppc32_pc_mappings: BTreeSet::new(),
        exact_boundaries: Default::default(),
        loader_function_entries: Vec::new(),
        loader_split_parts: Vec::new(),
        loader_max_size: 0,
        declared_names: BTreeMap::new(),
        declared_bytes: BTreeMap::new(),
        seeded: Default::default(),
        declared_revision: 0,
        anonymous_entries: Vec::new(),
        anonymous_symbols: std::cell::OnceCell::new(),
        canonical_entries: std::cell::RefCell::new(None),
        entry_names: std::cell::RefCell::new(None),
        assertions: Rc::default(),
        function_assertion_slots: Rc::default(),
        prototype_checks: Default::default(),
        assertion_outcomes: Vec::new(),
        pending_prototypes: BTreeMap::new(),
        pending_prototype_entries: BTreeMap::new(),
        raw_address_units: None,
        memory_map: None,
        mapped_spaces: Vec::new(),
        raw_dumps: false,
        intel_hex: false,
        import_slots: Default::default(),
        function_address_aliases: BTreeMap::new(),
        symbol_underscore_prefix: false,
        load_notes: Vec::new(),
        elf_functions: Default::default(),
        loader_aliases: BTreeMap::new(),
        stub_imports: BTreeMap::new(),
        loader_records: LoaderRecords::default(),
        analysis_data_names: Vec::new(),
    }
}

/// C++ `symboltab->setPropertyRange(Varnode::readonly, *iter)` over the ranges
/// [`loader_readonly_ranges`] gathered. Loader markup, not a gated pass, so it
/// is applied eagerly at load.
fn apply_readonly_ranges(prog: &mut ConsoleProgram, ranges: &[(Address, Address)]) {
    for (first, last_open) in ranges {
        prog.arch_mut().symboltab.set_property_range(
            kuna_decomp::varnode::varnode_flags::readonly,
            first,
            last_open,
        );
    }
}

/// Bootstrap a headerless byte image at a caller-supplied target and base.
pub fn bootstrap_from_raw(
    path: &str,
    target: &str,
    base: u64,
    entries: &[u64],
    isa: Option<ArmIsa>,
    spec_roots: &[String],
) -> KunaResult<ConsoleProgram> {
    Bootstrap::new(spec_roots).target(target).arm_isa(isa).raw(path, base, entries)
}

/// [`bootstrap_from_raw`] over the file, or over `bytes` built in memory.
pub(crate) fn bootstrap_raw_image(
    path: &str,
    target: &str,
    base: u64,
    entries: Option<&[u64]>,
    isa: Option<ArmIsa>,
    languages: &(impl Languages + ?Sized),
    bytes: Option<Vec<u8>>,
) -> KunaResult<ConsoleProgram> {
    if target.trim().is_empty() {
        return Err(KunaError::lowlevel(
            "raw image input requires --target <SLEIGH-language-id>",
        ));
    }
    let entries = match entries {
        Some([]) => return Err(KunaError::lowlevel(
            "raw image input requires at least one --entry or --addr",
        )),
        Some(entries) => entries,
        None => &[],
    };

    let registry = build_registry();
    let capability = RawBinaryArchitectureCapability::new();
    let mut raw = capability.build_architecture(path, target);
    let db = languages.database(&registry)?;
    raw.resolve_architecture(&db)?;
    if raw.sleigh().language_index() < 0 {
        return Err(KunaError::lowlevel(format!(
            "No sleigh specification for architecture {target}"
        )));
    }
    build_engine_and_init(raw.sleigh_mut(), &db)?;

    let code_space = default_code_space(raw.sleigh())?;
    let word_size = u64::from(code_space.get_word_size());
    let address_to_byte = |value: u64, label: &str| {
        value.checked_mul(word_size).ok_or_else(|| {
            KunaError::lowlevel(format!(
                "raw {label} 0x{value:x} overflows the target's {word_size}-byte code-space units"
            ))
        })
    };
    let base_bytes = address_to_byte(base, "base")?;
    match bytes {
        Some(bytes) => raw.build_loader_from_bytes(Rc::clone(&code_space), base, bytes),
        None => raw.build_loader_at(Rc::clone(&code_space), base)?,
    }
    let loader = raw
        .loader()
        .ok_or_else(|| KunaError::lowlevel("raw loader vanished after open"))?;
    let image_base = loader.vma();
    if image_base != base_bytes {
        return Err(KunaError::lowlevel(
            "raw loader and code-space base conversion disagree",
        ));
    }
    let image_size = loader.file_size();
    if image_size == 0 {
        return Err(KunaError::lowlevel("raw image is empty"));
    }
    let image_end = image_base
        .checked_add(image_size)
        .ok_or_else(|| KunaError::lowlevel("raw image base plus file size overflows"))?;
    let display_image_base = code_offset_in_target_units(image_base, word_size);
    let display_image_end = code_end_in_target_units(image_end, word_size);
    if image_end - 1 > code_space.get_highest() {
        return Err(KunaError::lowlevel(format!(
            "raw image range 0x{display_image_base:x}..0x{display_image_end:x} exceeds the target address space"
        )));
    }

    let arch_id = raw.sleigh().arch_id().to_string();
    let arm32 = is_arm32_language(&arch_id);
    if arm32 && isa.is_none() {
        return Err(KunaError::lowlevel(
            "raw ARM32 input requires --isa arm or --isa thumb",
        ));
    }
    let mut normalized_entries = Vec::new();
    for &entry in entries {
        let entry_units = if arm32 { entry & !1 } else { entry };
        let normalized = address_to_byte(entry_units, "entry")?;
        if normalized < image_base || normalized >= image_end {
            let decimal = (word_size == 1)
                .then(|| crate::kuna_decimaladdress::hint(entry, |at| (image_base..image_end).contains(&at)))
                .flatten()
                .unwrap_or_default();
            return Err(KunaError::lowlevel(format!(
                "raw entry 0x{entry:x} is outside mapped range 0x{display_image_base:x}..0x{display_image_end:x}{decimal}"
            )));
        }
        if !normalized_entries.contains(&normalized) {
            normalized_entries.push(normalized);
        }
    }

    let ranges = [(image_base, image_size)];
    let input_context_paints = install_input_isa(
        raw.sleigh_mut().base_mut().unwrap(),
        &arch_id,
        &code_space,
        &ranges,
        isa,
        isa.is_some(),
    )?;
    if let Some(cs) = kuna_analysis::loader::kuna_realmodecs::raw_image_cs(image_base, image_size) {
        kuna_analysis::loader::kuna_realmodecs::paint(
            raw.sleigh().base().unwrap(),
            &code_space,
            &[(image_base, cs)],
        );
    }

    if matches!(
        kuna_decomp::kuna_langfamily::language_id(&arch_id),
        "PowerPC:BE:32:default" | "PowerPC:LE:32:default"
    ) {
        let arch = raw.sleigh_mut().base_mut().expect("initialized raw architecture");
        arch.raw_ppc32 = Some(kuna_decomp::kuna_funcboundflow::RawPpc32 {
            image: image_base..image_end,
            explicit: normalized_entries.iter().copied().collect(),
        });
    }
    let pending_synthetic_entries = normalized_entries
        .into_iter()
        .map(|entry| Address::new(Rc::clone(&code_space), entry))
        .collect();
    let description = raw
        .sleigh()
        .base()
        .unwrap()
        .get_description()
        .to_string();
    let image = raw
        .take_loader()
        .ok_or_else(|| KunaError::lowlevel("raw loader vanished after validation"))?;
    raw.sleigh_mut()
        .base_mut()
        .unwrap()
        .set_loader(Box::new(image));

    let mut prog = empty_program(raw.into_sleigh(), registry, ProgramContainer::Raw, description);
    prog.pending_synthetic_entries = pending_synthetic_entries;
    prog.pending_analysis = input_isa_stash(input_context_paints);
    prog.analysis_code_space = Some(code_space);
    prog.raw_address_units = Some((word_size, arm32));
    prog.raw_dumps = true;
    Ok(prog)
}

/// The memory-map bootstrap behind [`Bootstrap::memory_map`]: each byte-backed
/// region of `map` loads its bytes at its address, each zero-filled region
/// reads as unknown memory, and the entries seed function discovery, pending
/// with their names. A [`MappedLoadImage`] stands in for the raw loader, and
/// the read-only and volatile regions are marked on the symbol table. `isa`
/// paints the executable regions as [`bootstrap_from_raw`] paints the whole
/// image, and a raw ARM32 map needs it just as a raw image does. `label` is
/// purely a display name; nothing is read from disk.
pub(crate) fn bootstrap_memory_map<'a>(
    label: &str,
    target: &str,
    build: impl FnOnce(&str) -> std::borrow::Cow<'a, LoadMap>,
    languages: &(impl Languages + ?Sized),
    isa: Option<ArmIsa>,
    view: bool,
) -> KunaResult<ConsoleProgram> {
    if target.trim().is_empty() {
        return Err(KunaError::lowlevel(
            "memory-map input requires a SLEIGH language id",
        ));
    }

    let registry = build_registry();
    let capability = RawBinaryArchitectureCapability::new();
    let mut raw = capability.build_architecture(label, target);
    let db = languages.database(&registry)?;
    raw.resolve_architecture(&db)?;
    if raw.sleigh().language_index() < 0 {
        return Err(KunaError::lowlevel(format!(
            "No sleigh specification for architecture {target}"
        )));
    }
    build_engine_and_init(raw.sleigh_mut(), &db)?;

    let code_space = default_code_space(raw.sleigh())?;
    let word_size = u64::from(code_space.get_word_size());
    let arch_id = raw.sleigh().arch_id().to_string();
    let arm32 = is_arm32_language(&arch_id);
    let map = build(code_space.get_name());
    let table_isa = (arm32
        && !map.vector_tables.is_empty()
        && map
            .vector_tables
            .iter()
            .all(|table| matches!(table, VectorTable::CortexM { .. })))
    .then_some(ArmIsa::Thumb);
    let effective_isa = isa.or(table_isa);
    if arm32 && effective_isa.is_none() {
        return Err(KunaError::lowlevel(
            "memory-map ARM32 input requires an ISA, arm or thumb",
        ));
    }
    let data_big_endian =
        db.descriptions()[raw.sleigh().language_index() as usize].is_big_endian();
    let plan = crate::kuna_memorymap::plan(
        &map,
        view,
        word_size,
        code_space.get_highest(),
        arm32,
        effective_isa == Some(ArmIsa::Thumb),
        data_big_endian,
    )
    .map_err(|e| KunaError::lowlevel(format!("memory map: {e}")))?;
    let bytes = MappedBytes::new(plan.regions)
        .map_err(|e| KunaError::lowlevel(format!("memory map: {e}")))?;
    let mut image = MappedLoadImage::new(label, bytes);
    image.attach_to_space(Rc::clone(&code_space));
    let mapped = Arc::clone(image.bytes());

    let input_context_paints = install_input_isa(
        raw.sleigh_mut().base_mut().unwrap(),
        &arch_id,
        &code_space,
        &plan.executable,
        effective_isa,
        isa.is_some(),
    )?;
    let real_mode: Vec<(u64, u16)> = plan
        .executable
        .iter()
        .map(|&(start, size)| {
            (
                start,
                kuna_analysis::loader::kuna_realmodecs::raw_image_cs(start, size).unwrap_or(0),
            )
        })
        .collect();
    if real_mode.iter().any(|&(_, cs)| cs != 0) {
        kuna_analysis::loader::kuna_realmodecs::paint(
            raw.sleigh().base().unwrap(),
            &code_space,
            &real_mode,
        );
    }

    let manager = raw.sleigh().base().unwrap().manage();
    let mut volatile = kuna_base::address::RangeList::new();
    for (name, regions) in &map.data_regions {
        let space = manager
            .get_space_by_name(name)
            .filter(|sp| kuna_decomp::kuna_dataspace::is_separate(manager, sp))
            .ok_or_else(|| KunaError::lowlevel(format!("memory map: not a separate memory space: {name}")))?;
        if regions.iter().any(|region| region.execute) {
            return Err(KunaError::lowlevel(format!("memory map: executable region in data space {name}")));
        }
        let error = |e: String| KunaError::lowlevel(format!("memory map ({name}): {e}"));
        let data = crate::kuna_memorymap::map_regions(
            regions,
            u64::from(space.get_word_size()),
            space.get_highest(),
        ).map_err(error)?;
        for (start, size) in data.volatile {
            volatile.insert_range(Rc::clone(space), start, start + (size - 1));
        }
        let bytes = MappedBytes::new(data.regions).map_err(error)?;
        image.add_space(Rc::clone(space), Arc::new(bytes)).map_err(error)?;
    }
    let mapped_spaces = image.spaces().map(|(space, bytes)| (space.get_index(), Arc::clone(bytes))).collect();
    let readonly_ranges = loader_readonly_ranges(&image, manager);
    let litpool_const = kuna_decomp::kuna_litpoolconst::code_const_ranges(
        &image.section_snapshot(),
        &image.get_segments(),
    );
    for &(start, size) in &plan.volatile {
        volatile.insert_range(Rc::clone(&code_space), start, start + (size - 1));
    }
    let volatile_ranges: Vec<(Address, Address)> = volatile
        .iter()
        .map(|range| (range.get_first_addr(), range.get_last_addr_open(manager)))
        .collect();
    let description = raw.sleigh().base().unwrap().get_description().to_string();
    raw.sleigh_mut()
        .base_mut()
        .unwrap()
        .set_loader(Box::new(image));

    let mut prog = empty_program(
        raw.into_sleigh(),
        registry,
        ProgramContainer::Raw,
        description,
    );
    apply_readonly_ranges(&mut prog, &readonly_ranges);
    prog.arch_mut().litpool_const = Rc::new(litpool_const);
    for (first, last_open) in &volatile_ranges {
        prog.arch_mut().symboltab.set_property_range(
            kuna_decomp::varnode::varnode_flags::volatil,
            first,
            last_open,
        );
    }
    prog.pending_synthetic_entries = plan
        .entries
        .iter()
        .map(|&entry| Address::new(Rc::clone(&code_space), entry))
        .collect();
    prog.pending_entry_names = plan.names;
    prog.pending_table_names = plan.table_names;
    prog.raw_excluded_spans = plan.vector_table_spans;
    prog.pending_analysis = input_isa_stash(input_context_paints);
    prog.analysis_code_space = Some(code_space);
    prog.raw_address_units = Some((word_size, arm32));
    prog.memory_map = Some(mapped);
    prog.mapped_spaces = mapped_spaces;
    Ok(prog)
}

/// Remove every half-open `[cut_lo, cut_hi)` span in `excluded` from the
/// half-open ranges in `ranges`.
fn subtract_spans(mut ranges: Vec<(u64, u64)>, excluded: &[(u64, u64)]) -> Vec<(u64, u64)> {
    for &(cut_lo, cut_hi) in excluded {
        if cut_lo >= cut_hi {
            continue;
        }
        let mut next = Vec::with_capacity(ranges.len());
        for (lo, hi) in ranges {
            if cut_hi <= lo || cut_lo >= hi {
                next.push((lo, hi));
            } else {
                if cut_lo > lo {
                    next.push((lo, cut_lo));
                }
                if cut_hi < hi {
                    next.push((cut_hi, hi));
                }
            }
        }
        ranges = next;
    }
    ranges
}

/// Bootstrap a real image on disk (object, TE, DOS MZ, Intel HEX or located Carmel),
/// choosing the loader by the file's own bytes. The one dispatcher the CLI,
/// the browser front-end, and the console share, so a container one of them
/// accepts is accepted by all. The XML corpus format is the console's alone
/// ([`bootstrap_from_file`]); a headerless image needs [`bootstrap_from_raw`]'s
/// explicit target and base.
pub fn bootstrap_from_image_with_isa(
    path: &str,
    target: &str,
    spec_roots: &[String],
    isa: Option<ArmIsa>,
) -> KunaResult<ConsoleProgram> {
    Bootstrap::new(spec_roots).target(target).arm_isa(isa).image(path)
}

/// The image dispatch behind every image bootstrap; `from_env` as in
/// [`bootstrap_object`].
pub(crate) fn bootstrap_image(
    path: &str,
    target: &str,
    languages: &(impl Languages + ?Sized),
    isa: Option<ArmIsa>,
    options: &LoadOptions,
    from_env: bool,
    observe_source: Option<&mut dyn FnMut(&[u8])>,
) -> KunaResult<ConsoleProgram> {
    if file_is_te_image(path) {
        let _load = enter_load(options, from_env);
        bootstrap_te(path, target, languages, isa, observe_source)
    } else if let Some(bytes) = file_mz_or_carmel(path) {
        let _load = enter_load(options, from_env);
        if let Some(observe) = observe_source {
            observe(&bytes);
        }
        if kuna_analysis::loader::carmel_image::recognizes(&bytes) {
            kuna_carmel::load(path, &bytes, target, languages, isa)
        } else {
            bootstrap_mz_bytes(path, &bytes, target, languages, isa)
        }
    } else {
        bootstrap_object(ObjectInput::Image(path, observe_source), target, languages, isa, options, from_env)
    }
}

/// Put a load's options in force on this thread: `options` for an
/// explicit-options load, the live environment for an entry point that takes
/// none (`options` is then [`LoadOptions::from_env`], read for the bootstrap's
/// own decisions). The program built under the scope keeps that choice.
fn enter_load(options: &LoadOptions, from_env: bool) -> kuna_decomp::kuna_loadoptions::LoadScope {
    if from_env {
        kuna_decomp::kuna_loadoptions::enter_environment()
    } else {
        options.enter()
    }
}

/// A located Carmel module or a plain DOS `MZ` executable. A PE is turned
/// away on its `e_lfanew` signature before the whole file is read.
fn file_mz_or_carmel(path: &str) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 0x40];
    let got = file.read(&mut head).ok()?;
    if kuna_analysis::loader::carmel_image::recognizes(&head[..got]) {
        return std::fs::read(path).ok();
    }
    if got < 2 || !matches!(&head[..2], b"MZ" | b"ZM") {
        return None;
    }
    if got == head.len() {
        let lfanew = u32::from_le_bytes([head[0x3c], head[0x3d], head[0x3e], head[0x3f]]);
        let mut sig = [0u8; 4];
        let is_pe = file.seek(SeekFrom::Start(u64::from(lfanew))).is_ok()
            && file.read_exact(&mut sig).is_ok()
            && &sig == b"PE\0\0";
        if is_pe {
            return None;
        }
    }
    let bytes = std::fs::read(path).ok()?;
    is_mz_dos_image(&bytes).then_some(bytes)
}

const MZ_RAW_IMAGE_HINT: &str = "to map the whole file as-is, use --raw-image --target \"x86:LE:16:Real Mode:default\" --base <address> and at least one --entry/--addr <address>";

/// Bootstrap an MS-DOS `MZ` executable as x86 real-mode code: its load module,
/// relocated at segment 0x1000, is the one mapped range, and its `CS:IP` the
/// seed entry that raw-image discovery widens from. An explicit target picks
/// another language.
pub fn bootstrap_from_mz_bytes(
    path: &str,
    bytes: &[u8],
    target: &str,
    spec_roots: &[String],
    isa: Option<ArmIsa>,
) -> KunaResult<ConsoleProgram> {
    Bootstrap::new(spec_roots).target(target).arm_isa(isa).mz_bytes(path, bytes)
}

/// DOS picks the segment an `MZ` load module runs at, so its code can move.
pub(crate) fn bootstrap_mz_bytes(
    path: &str,
    bytes: &[u8],
    target: &str,
    languages: &(impl Languages + ?Sized),
    isa: Option<ArmIsa>,
) -> KunaResult<ConsoleProgram> {
    let image = MzImage::parse(bytes)
        .map_err(|error| KunaError::lowlevel(format!("{}; {MZ_RAW_IMAGE_HINT}", error.explain())))?;
    if let Some(packer) = image.packer {
        let unpack = match packer {
            "PKLITE" => "run `kuna unpack`",
            _ => "for example with `deark -m lzexe`",
        };
        kuna_base::notes::say_once(
            path,
            &format!(
                "[kuna mz] {path}: {packer}-compressed; its code is the decompressor stub and \
                 a packed body, so unpack it first ({unpack})"
            ),
        );
    }
    if image.skipped_relocations > 0 {
        kuna_base::notes::say_once(
            path,
            &format!(
                "[kuna mz] {path}: {} relocation(s) name a word outside the load module and were not applied",
                image.skipped_relocations
            ),
        );
    }
    let target = kuna_analysis::loadimage_object::explicit_language_target(target).unwrap_or(MZ_LANGUAGE);
    let entry = image.entry;
    let evidence = kuna_analysis::listing::kuna_mzsweep::MzEvidence::new(
        image.base,
        image.module.clone(),
        image.relocated_words.clone(),
    );
    let fpu_emu_evidence = kuna_decomp::kuna_fpuemu::emulator_evidence(&image.module);
    let mut program = bootstrap_raw_image(
        path,
        target,
        image.base,
        Some(&[entry]),
        isa,
        languages,
        Some(image.module.clone()),
    )?;
    program.arch_mut().runtime_code_relocation = true;
    if let Some(space) = program.analysis_code_space.clone() {
        kuna_analysis::loader::kuna_realmodecs::paint(program.arch(), &space, &image.code_segments);
        if target.starts_with("x86:LE:16:Real Mode") {
            let arch = program.arch();
            let startup = kuna_analysis::loader::kuna_mzdgroup::startup_ds(arch, arch.translate(), &space, &image);
            program.arch_mut().mz_dgroup = startup.map(|startup| kuna_decomp::kuna_mzdgroup::MzDataSegment {
                ds: startup.ds,
                start: image.base,
                end: image.base + image.module.len() as u64,
                entry,
                others: startup.others,
            });
            kuna_decomp::kuna_mzdgroup::apply(program.arch());
        }
    }
    program.arch_mut().fpu_emu_evidence = fpu_emu_evidence;
    kuna_decomp::kuna_fpuemu::apply(program.arch());
    program.record_image_entry(entry);
    program.mz_evidence = Some(evidence);
    let mapped = program.sections();
    if let Some(space) = program.analysis_code_space.clone() {
        kuna_analysis::loader::kuna_pcmemory::paint_volatile(program.arch_mut(), &space, &mapped);
    }
    Ok(program)
}

/// [`bootstrap_from_image_with_isa`] with the ARM decode mode read from the
/// `KUNA_ARM_ISA` environment bridge, as [`bootstrap_from_object`] reads it.
pub fn bootstrap_from_image(
    path: &str,
    target: &str,
    spec_roots: &[String],
) -> KunaResult<ConsoleProgram> {
    Bootstrap::new(spec_roots).target(target).image(path)
}

/// Whether the file at `path` opens as a UEFI TE, reading only the bytes the
/// format probe needs. An unreadable file is not a TE; the loader that then
/// opens it reports why.
fn file_is_te_image(path: &str) -> bool {
    std::fs::File::open(path)
        .and_then(|mut file| reader_is_te_image(&mut file))
        .unwrap_or(false)
}

fn reader_is_te_image(reader: &mut impl std::io::Read) -> std::io::Result<bool> {
    let mut prefix = [0u8; TE_PROBE_LEN];
    match reader.read_exact(&mut prefix) {
        Ok(()) => Ok(is_te_image(&prefix)),
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

/// Bootstrap a UEFI TE image without converting it to PE or ELF.
///
/// The TE loader owns section/file translation, the image base, and the sole
/// container entry point. An optional target can select the SLEIGH language,
/// but it cannot replace or rebase the container mappings. ARMNT supplies
/// automatic whole-image Thumb context; the mixed ARM machines arm the
/// `entrythumbflow` walk when the entry carries the Thumb bit; an explicit
/// `--isa` overrides both.
pub fn bootstrap_from_te(
    path: &str,
    target: &str,
    spec_roots: &[String],
    isa: Option<ArmIsa>,
) -> KunaResult<ConsoleProgram> {
    Bootstrap::new(spec_roots).target(target).arm_isa(isa).te(path)
}

pub(crate) fn bootstrap_te(
    path: &str,
    target: &str,
    languages: &(impl Languages + ?Sized),
    isa: Option<ArmIsa>,
    observe_source: Option<&mut dyn FnMut(&[u8])>,
) -> KunaResult<ConsoleProgram> {
    let bytes = std::fs::read(path).map_err(|error| {
        KunaError::lowlevel(format!("Unable to open TE image file: {path}: {error}"))
    })?;
    if let Some(observe) = observe_source {
        observe(&bytes);
    }
    bootstrap_te_bytes(path, &bytes, target, languages, isa)
}

/// [`bootstrap_from_te`] over bytes a caller has already read.
pub fn bootstrap_from_te_bytes(
    path: &str,
    bytes: &[u8],
    target: &str,
    spec_roots: &[String],
    isa: Option<ArmIsa>,
) -> KunaResult<ConsoleProgram> {
    Bootstrap::new(spec_roots).target(target).arm_isa(isa).te_bytes(path, bytes)
}

pub(crate) fn bootstrap_te_bytes(
    path: &str,
    bytes: &[u8],
    target: &str,
    languages: &(impl Languages + ?Sized),
    isa: Option<ArmIsa>,
) -> KunaResult<ConsoleProgram> {
    let target = kuna_analysis::loadimage_object::explicit_language_target(target).unwrap_or("");
    let registry = build_registry();
    let mut loader = TeLoadImage::from_bytes_with_target(path, bytes, target)?;
    let arch_type = String::from_utf8_lossy(&loader.get_arch_type()).into_owned();
    let mut sleigh = build_sleigh_for_loader(
        path,
        target,
        languages,
        &registry,
        &arch_type,
        loader.fallback_arch_id(),
    )?;
    let code_space = default_code_space(&sleigh)?;
    loader.attach_to_space(Rc::clone(&code_space));
    let segments = loader.get_segments();
    for &(start, size, _) in &segments {
        let end = start
            .checked_add(size)
            .ok_or_else(|| KunaError::lowlevel("TE section load range overflows"))?;
        if end == 0 || end - 1 > code_space.get_highest() {
            return Err(KunaError::lowlevel(format!(
                "TE section range 0x{start:x}..0x{end:x} exceeds the target address space"
            )));
        }
    }

    let arch_id = sleigh.arch_id().to_string();
    let arm32_target = is_arm32_language(&arch_id);
    let machine_isa = (arm32_target && loader.whole_image_thumb()).then_some(ArmIsa::Thumb);
    let entry_thumb_only =
        isa.is_none() && machine_isa.is_none() && loader.entry_thumb_hint() && arm32_target;
    let code_ranges = |mappings: &[(u64, u64, u32)]| -> Vec<(u64, u64)> {
        mappings
            .iter()
            .filter_map(|&(addr, size, flags)| (flags & section_flags::CODE != 0).then_some((addr, size)))
            .collect()
    };
    let executable_ranges = code_ranges(&segments);
    // Start with file-backed bytes; successful overlays add their executable
    // spans before the walk. Uninitialized tails would decode as Thumb no-ops.
    let walkable_ranges = code_ranges(&loader.file_backed_segments());
    let litpool_const =
        kuna_decomp::kuna_litpoolconst::code_const_ranges(&loader.file_backed_segments(), &[]);
    let readonly_ranges = loader_readonly_ranges(&loader, sleigh.base().unwrap().manage());
    let entry = loader.entry();
    let image_metadata = ProgramImageMetadata {
        entry: Some(entry),
        sections: loader.section_metadata(),
        image_base: None,
    };
    sleigh.base_mut().unwrap().runtime_code_relocation = loader.runtime_code_relocation();
    sleigh.base_mut().unwrap().set_loader(Box::new(loader));
    let input_context_paints = install_input_isa(
        sleigh.base_mut().unwrap(),
        &arch_id,
        &code_space,
        &executable_ranges,
        isa.or(machine_isa),
        isa.is_some(),
    )?;

    let description = sleigh.base().unwrap().get_description().to_string();
    let mut program = empty_program(sleigh, registry, ProgramContainer::Te, description);
    program.pending_synthetic_entries = vec![Address::new(Rc::clone(&code_space), entry)];
    program.image_metadata = Some(image_metadata);
    program.pending_analysis = input_isa_stash(input_context_paints);
    program.pending_entry_thumb = entry_thumb_only.then_some(PendingEntryThumb {
        executable_ranges: walkable_ranges,
        entry,
    });
    program.analysis_code_space = Some(code_space);
    apply_readonly_ranges(&mut program, &readonly_ranges);
    program.arch_mut().litpool_const = Rc::new(litpool_const);
    Ok(program)
}

/// Bootstrap a [`ConsoleProgram`] from a **real object-format** binary on disk
/// (the kuna analog of the C++ console's BFD path: `LoadImageBfd` +
/// `RawBinaryArchitecture`/the resolved arch).
///
/// Format-neutral by construction: it drives the `object`-crate
/// [`ObjectLoadImage`] (which funnels every format-specific decision through the
/// `ObjectFormat` boundary) in place of the XML loader, so it serves ELF, PE,
/// Mach-O and COFF uniformly. Open the object (parse
/// machine/segments/symbols), take the SLEIGH language id straight off the
/// loader's `getArchType()` (the `resolveArchitecture` loader branch — C++
/// `loader->getArchType()`), build the engine, attach the default code space to
/// the loader (the C++ `RawBinaryArchitecture::postSpecFile` /
/// `LoadImageBfd::attachToSpace` tail), read the function symbols, then hand the
/// loader to the engine.
///
/// `target` is an optional explicit language id (the `load file <target> <path>`
/// first token, C++ BFD target): empty or `default` requests automatic selection;
/// other values override the object-derived id (so an unmapped machine can still
/// be driven), exactly as the C++
/// `getTarget()` path takes precedence over the loader's arch type.
pub fn bootstrap_from_object(
    path: &str,
    target: &str,
    spec_roots: &[String],
) -> KunaResult<ConsoleProgram> {
    Bootstrap::new(spec_roots).target(target).object(path)
}

/// The MIPS t9 entry probe: the PIC-setup seed for `entry`, truncated to the
/// `register_bytes`-wide t9. It reads the loader's live bytes on each call
/// rather than holding them, because `adjust_vma` must own them exclusively to
/// rebase the image; the loader is never mutably borrowed while a function
/// handle is built.
fn mips_t9_probe(
    image: Rc<std::cell::RefCell<Box<dyn kuna_sleigh::loadimage::LoadImage>>>,
    elf32: bool,
    little: bool,
    register_bytes: u32,
) -> Rc<dyn Fn(&Address) -> Option<u64>> {
    let mask = kuna_base::address::calc_mask(register_bytes as i32);
    Rc::new(move |entry| {
        let loader = image.try_borrow();
        debug_assert!(loader.is_ok(), "load image mutably borrowed while building a function handle");
        let bytes = loader.ok()?.shared_bytes()?;
        Some(kuna_analysis::loader::kuna_mipsentry::value(&*bytes, entry.get_offset(), elf32, little)? & mask)
    })
}

/// (kuna) What the image's `.eh_frame` (`layout`: its range, and the `.text`
/// and `.got` addresses) states about the stack pointer inside a function, on
/// x86 (`kuna_framealign` reads it), apart from the function at the image
/// `entry`, which the kernel enters. The FDEs are read on first use, through
/// the mapped bytes, so a relocatable object's are relocated.
fn stated_stack_probe(
    archid: &str,
    image: Rc<std::cell::RefCell<Box<dyn kuna_sleigh::loadimage::LoadImage>>>,
    layout: ((u64, u64), Option<u64>, Option<u64>),
    entry: Option<u64>,
) -> Option<Rc<dyn Fn(u64) -> Option<i64>>> {
    // DWARF numbers the stack pointer 7 on x86-64 and 4 on i386.
    let (address_size, sp) = if archid.starts_with("x86:LE:64:") {
        (8, 7)
    } else if archid.starts_with("x86:LE:32:") {
        (4, 4)
    } else {
        return None;
    };
    let read: std::cell::OnceCell<Option<kuna_analysis::loader::kuna_ehstack::EhStack>> = std::cell::OnceCell::new();
    Some(Rc::new(move |addr| {
        if read.get().is_none() {
            let loader = image.try_borrow().ok()?;
            let bytes = loader.shared_bytes()?;
            let (frame, text, got) = layout;
            let stack = kuna_analysis::loader::kuna_ehstack::EhStack::read(&*bytes, frame, text, got, true, address_size, sp, entry);
            let _ = read.set(stack);
        }
        read.get()?.as_ref()?.sp_offset(addr)
    }))
}

/// Explicit-input-context form of [`bootstrap_from_object`]: the ARM decode
/// mode comes from `isa`, the load-time options from the environment.
/// [`Bootstrap`] takes both explicitly.
pub fn bootstrap_from_object_with_isa(
    path: &str,
    target: &str,
    spec_roots: &[String],
    isa: Option<ArmIsa>,
) -> KunaResult<ConsoleProgram> {
    Bootstrap::new(spec_roots).target(target).arm_isa(isa).object(path)
}

pub(crate) enum ObjectInput<'path, 'observe> {
    Disk(&'path str),
    /// Image dispatch also accepts Intel HEX. Object-only callers do not.
    Image(&'path str, Option<&'observe mut dyn FnMut(&[u8])>),
    Bytes(&'path str, Vec<u8>),
}

/// The object bootstrap. `from_env` is set by the entry points that take no
/// options: their load and the program it builds read the environment live, and
/// they publish the image's Go toolchain version in
/// [`GOVERSION_ENV`](kuna_decomp::kuna_goreg::GOVERSION_ENV) (cleared for a
/// non-Go image). An explicit-options load leaves the environment alone and
/// never reads it. The options are in force from the first byte read.
pub(crate) fn bootstrap_object(
    input: ObjectInput<'_, '_>,
    target: &str,
    languages: &(impl Languages + ?Sized),
    isa: Option<ArmIsa>,
    options: &LoadOptions,
    from_env: bool,
) -> KunaResult<ConsoleProgram> {
    let _caller = enter_load(options, from_env);
    let image = matches!(input, ObjectInput::Image(..));
    let (path, read, observe_source) = match input {
        ObjectInput::Disk(path) => (path, None, None),
        ObjectInput::Image(path, observe) => (path, None, observe),
        ObjectInput::Bytes(path, bytes) => (path, Some(bytes), None),
    };

    let requested = target;
    let target = kuna_analysis::loadimage_object::explicit_language_target(target).unwrap_or("");
    let mapped = if read.is_none() && observe_source.is_none() {
        kuna_analysis::image_bytes::ImageBytes::map_thin_macho(path)?
    } else {
        None
    };
    let (bytes, load_notes, selected_fileset_entry) = match mapped {
        Some(bytes) => (bytes, Vec::new(), false),
        None => {
            // Read the image bytes once: reused for the loader AND the analysis-pass
            // object::File view (the analyzers need a parsed object the loader drops).
            let bytes = match read {
                Some(bytes) => bytes,
                None => match kuna_analysis::loader::kuna_dyldcache::read_selected_image(Path::new(path)) {
                    Some(image) => image.map_err(|e| KunaError::lowlevel(format!("{path}: {e}")))?,
                    None => std::fs::read(path)
                        .map_err(|e| KunaError::lowlevel(format!("Unable to open image file: {path}: {e}")))?,
                },
            };
            if let Some(observe) = observe_source {
                observe(&bytes);
            }
            if image && kuna_analysis::loader::ihex::recognizes(&bytes) {
                if options.macho_slice.is_some() {
                    return Err(KunaError::lowlevel("--slice does not apply to Intel HEX"));
                }
                let boot = Bootstrap::new(languages).target(requested).arm_isa(isa);
                let boot = if from_env { boot } else { boot.options(options) };
                return boot.intel_hex(path, &bytes);
            }
            // (kuna `kernelcache`) IMG4 / IM4P / LZFSE / complzss unwrapping and MH_FILESET
            // entry selection, ahead of every other normalization.
            let choice = kuna_decomp::kuna_kernelcache::KernelcacheChoice::in_force();
            let peeled = kuna_analysis::loader::kuna_kernelcache::peel_file(Path::new(path), bytes, &choice)
                .map_err(KunaError::lowlevel)?;
            let selected_fileset_entry = peeled.fileset.is_some();
            if let Some(note) = &peeled.note {
                kuna_base::notes::say_once(path, &format!("[kuna] {note}"));
            }
            let bytes = peeled.bytes;
            // (PR-8) Mach-O fat / universal (`0xcafebabe`) peel: `object::File::parse`
            // is a thin, single-arch view and cannot parse a fat header, so a universal
            // binary is reduced to ONE arch slice's bytes here — the single, canonical
            // slice-selection point (design §3.4). Everything downstream (the loader, the
            // analysis passes, the deferred-Listing stash) then sees the SAME thin slice,
            // exactly as for a thin Mach-O. The slice preference is `--slice` (env
            // `KUNA_MACHO_SLICE`) or the `--target` stem, else x86-64 → arm64 → first.
            // Non-fat input is untouched (the peel returns the bytes verbatim).
            let bytes = select_macho_slice(bytes, options.macho_slice.as_deref(), target);
            let bytes = kuna_analysis::loader::nso::normalize(bytes)
                .map_err(|e| KunaError::lowlevel(format!("{path}: {e}")))?;
            // (kuna) ELF section-table tolerance: the second normalization at this same
            // canonical point. An ELF's section table is link-time metadata, but `object`
            // validates it eagerly, so one corrupt half-word rejected an image whose
            // program headers described every loadable byte -- and every kuna surface
            // exited 1 on a file `readelf -l` reads happily. Clearing the unusable table
            // here (and only here) means the loader AND the analysis passes below see the
            // same recovered view. A file with a usable section table is untouched.
            let (bytes, shdr_note) = kuna_analysis::loader::elf_shdr::tolerate_unusable_section_table(bytes);
            // (kuna) PE DOS-magic tolerance: an `e_magic` that is not `MZ` in front of an
            // `e_lfanew` that still reaches `PE\0\0` is rewritten in the loaded copy only,
            // before the data-directory clamp, which reads the headers behind it.
            let (bytes, dosmagic_note) = kuna_analysis::loader::pe_dosmagic::tolerate_corrupt_dos_magic(bytes);
            // (kuna) PE data-directory tolerance: the same normalization one format over.
            // A PE's `NumberOfRvaAndSizes` is declared separately from the room its own
            // optional header gives the directory array, and packers overwrite it; Windows
            // reads whatever fits, `object` insists on the declared count and rejects the
            // image before any code is mapped. Clamping here (and only here) keeps the
            // loader and the analysis passes on the same recovered view, and reads the
            // imports from the real table rather than fabricating one.
            let (bytes, datadir_note) =
                kuna_analysis::loader::pe_datadirs::tolerate_oversized_data_directories(bytes);
            let load_notes: Vec<String> =
                [shdr_note, dosmagic_note, datadir_note].into_iter().flatten().collect();
            (kuna_analysis::image_bytes::ImageBytes::from(bytes), load_notes, selected_fileset_entry)
        }
    };
    for note in &load_notes {
        kuna_base::notes::say_once(path, &format!("[kuna] {note}"));
    }
    // (kuna goreg) The Go toolchain version is a BUILD-TIME fact: the goreg
    // shells are interned inside the cspec decode during the sleigh build
    // below, upstream of every per-image fact write, and their layouts drift
    // by release (go1.23's g.syscallbp, go1.25's dropped gobuf.ret), and a
    // release older than the register ABI takes the stack model. It travels
    // on the load options, which every gate below reads; this scope replaces the
    // caller's until the load returns.
    // An environment-reading load takes the version from the image alone: a
    // stale `KUNA_GOVERSION` must not outlive a non-Go image.
    let registry = build_registry();
    let mut options = options.clone();
    let stated = if from_env { None } else { options.go_version };
    options.go_version =
        kuna_analysis::loader::gobuildinfo::go_toolchain_version(&bytes).or(stated);
    if from_env {
        match options.go_version {
            Some((maj, min)) => {
                std::env::set_var(kuna_decomp::kuna_goreg::GOVERSION_ENV, format!("{maj}.{min}"))
            }
            None => std::env::remove_var(kuna_decomp::kuna_goreg::GOVERSION_ENV),
        }
    }
    let _load = enter_load(&options, from_env);
    let explicit_isa = isa.is_some();
    let import_proofs = kuna_analysis::loader::ImportProofScope::enter(&bytes);
    // LoadImageBfd(filename) + open(): parse the ELF (machine, segments, symbols).
    let mut loader =
        ObjectLoadImage::from_image_bytes_with_target(path, bytes.clone(), target)?;

    // resolveArchitecture: the arch id is the loader's getArchType() (the object
    // machine → SLEIGH language id), unless an explicit target overrides it;
    // buildSpecFile -> buildTranslator -> the Architecture::init tail follow.
    let arch_type = String::from_utf8_lossy(&loader.get_arch_type()).into_owned();
    let mut sleigh = build_sleigh_for_loader(
        path,
        target,
        languages,
        &registry,
        &arch_type,
        loader.fallback_arch_id(),
    )?;

    // (kuna) MIPS import-name recovery (Increment 27): the o32 ABI calls libc
    // imports indirectly through a GOT slot (`lw $t9, off($gp); jalr $t9`), with no
    // `.plt` code section and no `R_MIPS_JUMP_SLOT` relocations.  `elf_plt` names
    // each import's `.MIPS.stubs` stub and marks the GOT external slots constant
    // (`ObjectLoadImage::const_ranges` → `get_readonly`); turning on
    // `readonlypropagate` for MIPS lets `ActionVarnodeProps::fillinReadOnly` fold
    // the GOT load to the stub address so the call resolves to the import name
    // (`puts`/`printf`) instead of `sub_<addr>`.  Scoped to MIPS so non-MIPS
    // ELF output is unchanged; `option readonly off` restores the raw GOT load.
    // The XML datatest path never reaches `bootstrap_from_object`, so the parity
    // oracles are structurally untouched.
    if arch_type.starts_with("MIPS:") {
        sleigh.base_mut().unwrap().readonlypropagate = true;
    }

    // postSpecFile: attach the engine's default code space to the loader so its
    // loadFill/getNextSymbol build Addresses in the right space (C++
    // `RawBinaryArchitecture::postSpecFile`'s `attachToSpace(getDefaultCodeSpace())`).
    let code_space = default_code_space(&sleigh)?;
    loader.attach_to_space(Rc::clone(&code_space));

    // The container's ARM decode-mode evidence, read off the one policy table
    // both PE-family loaders share: a whole-image claim paints every code
    // section; an entry that only carries the Thumb bit arms the
    // `entrythumbflow` walk, exactly as a TE with that shape does.
    let arch_id = sleigh.arch_id().to_string();
    sleigh.base_mut().unwrap().runtime_code_relocation = loader.runtime_code_relocation;
    let parsed = is_arm32_language(&arch_id)
        .then(|| kuna_analysis::loadimage_object::parse_object(&*bytes).ok())
        .flatten();
    sleigh.base_mut().unwrap().x86_dynamic_elf = arch_id.starts_with("x86:LE:")
        && bytes.starts_with(b"\x7fELF")
        && matches!(bytes.get(16..20), Some([3, 0, 62 | 3, 0]));
    let mips_linkage = loader.mips_linkage().filter(|_| arch_id.starts_with("MIPS:")).cloned();
    let isa = isa.or_else(|| {
        let file = parsed.as_ref()?;
        kuna_analysis::loadimage_object::arm_isa_hint(file, &bytes).map(|thumb| {
            if thumb {
                ArmIsa::Thumb
            } else {
                ArmIsa::Arm
            }
        })
    });
    let entry_thumb_walk = isa.is_none().then(|| {
        let file = parsed.as_ref()?;
        let entry = kuna_analysis::loadimage_object::arm_entry_thumb_hint(file, &bytes)?;
        Some(PendingEntryThumb { executable_ranges: loader.executable_ranges(), entry })
    }).flatten();
    drop(parsed);
    sleigh.base_mut().unwrap().mapped_flow_boundary_image =
        kuna_decomp::kuna_mappedflowboundary::eligible_elf(&bytes, &arch_id);
    // (kuna) A RISC-V header stating the soft- or single-float ABI drops the
    // hard-float models' direct-field structure rules.
    kuna_decomp::kuna_riscvfloatabi::apply(sleigh.base_mut().unwrap(), &bytes);
    let input_context_paints = install_input_isa(
        sleigh.base_mut().unwrap(),
        &arch_id,
        &code_space,
        &loader.executable_ranges(),
        isa,
        explicit_isa,
    )?;

    // Architecture::fillinReadOnlyFromLoader on the ELF path (the analog of the
    // XML path's collect-before-handoff above): gather the loader's read-only
    // ranges while the image is still in hand. Load-bearing for string rendering
    // (the printer's push_ptr_char_constant_ir gates a string literal on
    // is_read_only at the constant's address).
    let readonly_ranges = loader_readonly_ranges(&loader, sleigh.base().unwrap().manage());

    // Run the program-prep analysis passes (the kuna analyzer tier) over the
    // parsed object, keeping each pass's facts keyed by id. Read-only; the facts
    // are STASHED here and committed (gated) at `read symbols` — NOT eagerly —
    // so the per-pass `--option <id> on|off` flags (emitted by the CLI before
    // `read symbols`) are in effect when the commit runs (the deferred fix for
    // conflict #4, analysis-port-log.md). Bound to the real-ELF path ONLY — the
    // XML <binaryimage> bootstrap never runs these, so the datatest parity oracle
    // is structurally untouched.
    let android_jni = crate::kuna_androidjni::load(sleigh.base().unwrap(), &bytes)?;
    let mut pending_analysis = kuna_analysis::passes::prepare_console_analyses(
        &bytes,
        &loader,
        sleigh.base().unwrap(),
        // The Listing/xref tier's decoder: the engine's `Translate` (the same
        // `Sleigh` the decompile drives), coerced to `&dyn Translate`. The
        // `.sla` is loaded and the loadimage attached (above), so a flag-gated
        // `Listing::build` can decode through it. Default-off ⇒ unused.
        sleigh.base().unwrap().translate(),
    );
    if let Some(facts) = android_jni {
        sleigh.base_mut().unwrap().android_jni = true;
        pending_analysis.insert(0, ("android_jni", facts));
    }
    pending_analysis.extend(input_isa_stash(input_context_paints));
    let mut nullable = std::collections::BTreeMap::<u64, Vec<_>>::new();
    for record in loader.nullable_relocations() {
        nullable.entry(record.field).or_default().push(record.clone());
    }
    let mut literals = std::collections::BTreeSet::new();
    for record in loader.nullable_relocations() {
        literals.extend((0..16).map(|byte| record.symbol.wrapping_add(byte)));
        if record.slot != 0 { literals.extend((0..record.pointer_size as u64).map(|byte| record.slot + byte)); }
    }
    if !loader.reloc_sections().is_empty() {
        for &(lo, hi) in loader.import_slot_ranges() { literals.extend(lo..hi); }
        for &(slot, entry) in loader.function_address_aliases() {
            literals.extend((0..16).map(|byte| entry.wrapping_add(byte)));
            literals.extend((0..8).map(|byte| slot.wrapping_add(byte)));
        }
    }
    sleigh.base_mut().unwrap().nullable_literal_values = std::rc::Rc::new(literals);
    sleigh.base_mut().unwrap().nullable_relocations = std::rc::Rc::new(nullable);
    pending_analysis.extend(object_import_slot_stash(
        !loader.reloc_sections().is_empty(),
        loader.import_slot_ranges(),
    ));

    // (kuna `dynrelocs`) The PT_GNU_RELRO-frozen dynamic-relocation slots, read
    // off the same loader while it is still in hand. `readonly_ranges` above
    // already covers them (the loader reports them through `get_readonly`), which
    // paints `Varnode::readonly`; this second list is what lets
    // `ActionVarnodeProps` FOLD those particular reads without the program-wide
    // `option readonly`. Empty for a non-ELF, an `ET_REL` object, or the gate off.
    let dynreloc_const: Vec<(u64, u64)> = loader.dynreloc_const_ranges().to_vec();

    // (kuna, RE-need `bulk-decompilation-decodes-pe`) The import pointer slots,
    // read off the same loader: `read_loader_symbols_generic` below installs a
    // FunctionSymbol at each of them for call naming, and the whole-binary
    // enumeration needs to know those addresses hold a pointer, not a body.
    let import_slots: Vec<(u64, u64)> = loader.import_slot_ranges().to_vec();
    let function_address_aliases = loader.function_address_aliases().to_vec();
    // (kuna `pltlocal`) The PLT stubs the image's own relocations bind to a
    // function it defines, so a call through one is built at the definition.
    let plt_local: Vec<(u64, u64)> = loader.plt_local_targets().to_vec();
    let elfv1_tocs = loader.elfv1_descriptors().entry_tocs();
    let image_elfv1_toc = !loader.elfv1_descriptors().0.is_empty();
    let elf_functions = loader.elf_function_provenance().clone();
    let svc_prototypes = loader.take_svc_prototypes();
    // A `-fno-plt` call through a code import's GOT slot resolves to the
    // import's FunctionSymbol at the slot, so the slot is an entry too.
    let call_imports: Vec<u64> = elf_functions.imports.iter().copied()
        .chain(loader.reloc_symbols().iter().filter(|s| s.undefined).map(|s| s.vma))
        .chain(loader.got_function_slots().iter().map(|&(slot, _)| slot))
        .collect();
    let loader_aliases = loader.func_symbol_aliases();
    let stub_imports = loader.import_stubs();
    let loader_records = LoaderRecords {
        aliases: loader.func_symbol_spelling_records(),
        data: loader.data_symbol_records(),
        data_spellings: loader.data_symbol_spelling_records(),
        data_exports: loader.data_export_records(),
        data_markers: loader.data_marker_records(),
        import_slots: loader.import_slot_records(),
        segments: loader.segment_records(),
    };

    // (kuna `litpoolconst`) The image's executable read-only regions, read off the
    // same loader: `r-x` memory cannot be written, so the literal-pool words the
    // instruction stream carries inside itself fold to their constants without the
    // program-wide `option readonly`. Sections when the image has a usable table,
    // the `PF_X` load segments when it does not.
    let litpool_const: Vec<(u64, u64)> = kuna_decomp::kuna_litpoolconst::code_const_ranges(
        &loader.section_snapshot(),
        &kuna_sleigh::loadimage::LoadImage::get_segments(&loader),
    );
    let globalref_ranges: Vec<(u64, u64)> = loader.data_object_ranges().to_vec();
    let globalref_flash: Vec<(u64, u64)> = loader.flash_object_ranges().to_vec();
    let section_table = !loader.section_metadata().is_empty();
    let cstring_ranges: Vec<(u64, u64)> =
        kuna_decomp::kuna_cstringconst::literal_sections(
            loader.section_metadata().iter().map(|s| (s.name.as_str(), s.kind.as_str(), s.vma, s.size)),
        );

    // (kuna `bejoin callers`) The exception-table sections, at the addresses
    // the loader maps them to (an object's synthetic layout, relocated), so
    // the caller evidence can read the landing pads off the image's bytes, and
    // the function symbols' sizes, which end each function's extent.
    let eh_sections: Vec<(String, u64, u64)> = loader
        .section_metadata()
        .iter()
        .filter(|s| kuna_decomp::kuna_bejoin::is_exception_table(&s.name))
        .map(|s| (s.name.clone(), s.vma, s.size))
        .collect();
    // (kuna) The `.eh_frame` and the sections its pointers may be relative to,
    // for the stack the unwind table states inside a function.
    let section_at = |name: &str| loader.section_metadata().iter().find(|s| s.name == name).map(|s| (s.vma, s.size));
    let eh_frame_layout = section_at(".eh_frame")
        .map(|frame| (frame, section_at(".text").map(|t| t.0), section_at(".got").map(|g| g.0)));
    let eh_entry = loader.image_entry();
    let func_sizes = loader.func_symbol_sizes();
    let split_parts = loader.func_split_parts().to_vec();

    // readLoaderSymbols (the ELF FUNC symbols) BEFORE handing the loader off.
    let mut symbols = read_loader_symbols_generic(&loader, Some(&loader.func_symbol_records()));
    let object_sections: Vec<ObjectSectionLocation> = loader
        .reloc_sections()
        .iter()
        .map(|section| ObjectSectionLocation {
            index: section.index,
            name: section.name.clone(),
            vma: section.vma,
            size: section.size,
        })
        .collect();
    let relocations = relocation_lookup(loader.reloc_symbols());
    for symbol in &mut symbols {
        if let Some(info) = relocations(symbol.addr.get_offset()) {
            symbol.object_location = match (
                info.section_index,
                info.section_name.as_ref(),
                info.section_offset,
            ) {
                (Some(section_index), Some(section), Some(offset)) => Some(ObjectLocation {
                    section_index,
                    section: section.clone(),
                    offset,
                }),
                _ => None,
            };
            symbol.binding = Some(info.binding.clone());
            symbol.provenance = if info.undefined {
                EntryProvenance::UndefinedExternal
            } else {
                EntryProvenance::DefinedObject
            };
        }
    }
    drop(relocations);
    // The data half of the same symbol tables (`STT_OBJECT`), read here for the
    // same reason — the loader is about to be moved into the engine. Installed at
    // the analysis commit, after DWARF and the detected strings have claimed their
    // addresses. See `ConsoleProgram::loader_data_objects`.
    let loader_data_objects = loader.data_symbols();
    let loader_data_spellings = loader.data_symbol_raw_names();
    let loader_data_lookup_names: Vec<(u64, String)> = loader
        .data_exports()
        .iter()
        .cloned()
        .chain(loader_data_spellings.iter().map(|(addr, _, raw)| (*addr, raw.clone())))
        .collect();
    // The container entry and named section table, for the project README.
    let image_metadata = ProgramImageMetadata {
        entry: loader.image_entry(),
        sections: loader.section_metadata().to_vec(),
        image_base: loader.image_base(),
    };

    // (kuna `sourcelang`) Record the loader's source-language verdict on the
    // Architecture. Unlike the analyzer facts below this is not a pass output but
    // a one-value property of the image, and it has to reach the ENGINE (the
    // per-function rules in `kuna_rustabi` / `kuna_reloadarg`) rather than the
    // Listing, so it is written straight onto the arch here at load, upstream of
    // every `option` command (the `KUNA_SOURCELANG` loadtime override is already
    // applied by `effective_compiler_bytes`; the later `option sourcelang` arm
    // layers the per-run force on top). The XML `<binaryimage>` bootstrap never
    // reaches this line, which is why `option rustabi auto` is inert on the
    // datatest corpus by construction.
    let compiler = kuna_analysis::sourcelang::effective_compiler_bytes(&bytes);
    sleigh.base_mut().unwrap().source_lang_detected = compiler.to_source_lang();
    let rust_image = compiler == kuna_analysis::sourcelang::Compiler::Rustc;
    sleigh.base_mut().unwrap().rustc_stable_version =
        kuna_analysis::sourcelang::stable_rustc_version(&bytes, rust_image);
    if let Some(layout) = kuna_analysis::sourcelang::fmt_pieces_layout(&bytes, rust_image) {
        sleigh.base_mut().unwrap().rustc_pieces_layout = true;
        sleigh.base_mut().unwrap().rust_fmt_pieces_relro = layout.relro;
    }
    if matches!(sleigh.base().unwrap().rustc_stable_version, Some((1, 93, 0 | 1)))
        || sleigh.base().unwrap().rustc_pieces_layout
    {
        let metadata = kuna_analysis::sourcelang::formatter_metadata(&bytes);
        let formatters = metadata.integers;
        sleigh.base_mut().unwrap().rust_display_formatters = formatters
            .iter()
            .filter_map(|(&address, formatter)| {
                (formatter.kind == kuna_decomp::kuna_rustfmtflags::Trait::Display)
                    .then_some((address, formatter.primitive))
            })
            .collect();
        sleigh.base_mut().unwrap().rust_integer_formatters = formatters;
        sleigh.base_mut().unwrap().rust_str_display_formatters = metadata.strings;
        sleigh.base_mut().unwrap().rust_string_writer_methods = metadata.writers.methods;
        sleigh.base_mut().unwrap().rust_fmt_write_relro = metadata.writers.relro;
        sleigh.base_mut().unwrap().rust_io_writer_profiles = metadata.io_writers;
        sleigh.base_mut().unwrap().rust_fmt_constructors = metadata.constructors;
    }
    // (kuna `pebnames`) The same kind of one-bit image fact: is this a Windows
    // GUI/console PE, whose segment base holds a user-mode TEB?  `option pebnames
    // auto` acts only when it is.
    sleigh.base_mut().unwrap().image_windows_user =
        kuna_analysis::loader::format::pe::is_windows_user_mode_image(&bytes);
    // (kuna `calleereginputs`) And whether Microsoft's linker wrote the image:
    // `option calleereginputs auto` recovers MSVC's register arguments only then.
    sleigh.base_mut().unwrap().image_rich_header = kuna_analysis::sourcelang::has_rich_header(&bytes);
    // (kuna `syscallregs`) And whether this is a program for an operating
    // system's user space, whose system calls return a result: `option
    // syscallregs auto` acts only when it is.
    sleigh.base_mut().unwrap().image_os_userland =
        kuna_analysis::loader::format::elf_userland::is_os_userland_image(&bytes);
    if kuna_analysis::loader::nso::is_view(&bytes) {
        sleigh.base_mut().unwrap().horizon_svc = Some(kuna_analysis::loader::nso::svc_lookup());
    }
    // (kuna `linuxsyscall`) And whether it is an ELF built for Linux: `option
    // linuxsyscall auto` names an x86 `int 0x80` only when it is.
    sleigh.base_mut().unwrap().image_linux_elf =
        kuna_analysis::loader::format::elf_userland::is_linux_image(&bytes);
    let image_family = kuna_analysis::formatstring::kuna_fmtstatic::image_family(&bytes);
    // (kuna `chkstkdarwin`) And whether it is an Apple container: the Darwin
    // stack probe is removed only there.
    sleigh.base_mut().unwrap().image_apple =
        image_family == kuna_decomp::kuna_formatstring::ImageFamily::Apple;
    // (kuna) Apple's arm64 and armv7 lay C bitfields out by their own rules.
    sleigh.base().unwrap().refresh_bitfield_convention();
    // (kuna `formatstring`) And whether it is Android, whose x86-64 `long
    // double` is a binary128 passed in an XMM register.
    sleigh.base_mut().unwrap().image_android =
        kuna_analysis::loader::format::elf_userland::is_android_image(&bytes);
    // (kuna `callmechanisms`) And whether the loader validated PPC64 ELFv1
    // function descriptors (a linked image's or an object's `.opd`), whose ABI
    // reserves `0x28(r1)` for the TOC save: `option callmechanisms auto`
    // installs the cspec's TOC-reload return payloads only when it did.
    sleigh.base_mut().unwrap().image_elfv1_toc = image_elfv1_toc;
    // (kuna `formatstring`) And one more: does this target pass a variadic
    // argument the way it passes a named one? On AArch64 that is the container's
    // answer (Apple puts every vararg on the stack), which only the image knows.
    // (kuna, issue #666) And the last one-bit image fact: does this container
    // decorate a C identifier with a leading `_`? Read off the container magic
    // rather than the parsed file, so it costs nothing on the load path.
    let symbol_underscore_prefix = matches!(
        object::FileKind::parse(&*bytes),
        Ok(object::FileKind::MachO32 | object::FileKind::MachO64)
    );
    let vararg_abi = kuna_decomp::kuna_formatstring::vararg_abi(
        &sleigh.base().unwrap().archid,
        Some(image_family),
    );
    sleigh.base_mut().unwrap().format_vararg_abi = Some(vararg_abi);

    // Hand the loader to the engine (the C++ `loader` back-pointer the decode
    // reads on load_fill).
    sleigh.base_mut().unwrap().set_loader(Box::new(loader));

    let description = sleigh.base().unwrap().get_description().to_string();

    let mut prog = empty_program(sleigh, registry, ProgramContainer::Object, description);
    prog.arch_mut().loader_call_imports = Rc::new(call_imports.iter()
        .map(|&entry| Address::new(Rc::clone(&code_space), entry)).collect());
    if let Some(linkage) = mips_linkage {
        let (elf32, little) = (linkage.elf32, linkage.little);
        prog.arch_mut().loader_transfer_sites = Rc::new(linkage.transfers.into_iter()
            .map(|(site, _)| Address::new(Rc::clone(&code_space), site)).collect());
        prog.mips_library_vetoes.extend(elf_functions.ambiguous_mips_stubs.iter().copied());
        prog.arch_mut().loader_mips_imports = Rc::new(elf_functions.imports.iter()
            .map(|&entry| Address::new(Rc::clone(&code_space), entry)).collect());
        prog.arch_mut().loader_glibc_imports = Rc::new(elf_functions.glibc_imports.iter()
            .map(|(&entry, name)| (Address::new(Rc::clone(&code_space), entry), name.clone())).collect());
        if let Ok(loc) = prog.arch().get_register_varnode(b"t9") {
            prog.arch_mut().loader_mips_t9 = Some((loc.clone(), mips_t9_probe(
                prog.arch().translate().loader_rc(), elf32, little, loc.size)));
        }
    }
    prog.load_notes = load_notes;
    if let Ok(file) = kuna_analysis::loadimage_object::parse_object(&*bytes) {
        prog.libc_platform = kuna_analysis::protos::kuna_libcsigs::LibcPlatform::of(&file);
        prog.mode_symbols = kuna_analysis::loader::arm_markers::mapping_mode_starts(&file);
    }
    prog.record_loader_functions(&symbols, &split_parts);
    prog.symbols = SymbolStream::from_loader(symbols);
    prog.object_sections = object_sections;
    prog.image_metadata = Some(image_metadata);
    prog.selected_fileset_entry = selected_fileset_entry;
    // Stash the per-pass analysis facts + the code space for the gated commit
    // at `read symbols` (IfcReadSymbols -> commit_analysis_passes).
    prog.pending_analysis = pending_analysis;
    prog.analysis_code_space = Some(Rc::clone(&code_space));
    // Stash the image bytes + path, with the load's import proof, for the DEFERRED
    // Listing build (PR6 build-timing fix): the Listing is gated on `--option listing on`, set
    // by the CLI after `load file`, so it is built at the deferred commit
    // (`read symbols`) when the flag is known — not at load. `bytes` is moved
    // here (it is unused below this point).
    let cortexm_device = kuna_analysis::loader::kuna_cortexmdevice::is_cortexm_firmware(&bytes);
    prog.callwide = crate::kuna_callwide::State::object(&bytes);
    if explicit_isa {
        prog.callwide_unavailable("explicit decode mode requires a new complete image proof");
    }
    let proof_memo = import_proofs.memo();
    drop(import_proofs);
    prog.analysis_image = Some((path.to_string(), bytes, proof_memo));
    prog.loader_data_objects = loader_data_objects;
    prog.loader_data_lookup_names = loader_data_lookup_names;
    prog.loader_data_spellings = loader_data_spellings;
    prog.import_slots = crate::kuna_importslots::ImportSlots::new(import_slots);
    prog.function_address_aliases = function_address_aliases.into_iter().collect();
    prog.symbol_underscore_prefix = symbol_underscore_prefix;
    if let Ok(loc) = prog.arch().get_register_varnode(b"r2") {
        if loc.size == 8 {
            for (entry, val) in elfv1_tocs {
                let begin = Address::new(Rc::clone(&code_space), entry);
                prog.arch_mut().loader_entry_tracks.entry(begin).or_default()
                    .push(kuna_sleigh::globalcontext::TrackedContext { loc: loc.clone(), val });
            }
        }
    }
    prog.elf_functions = elf_functions;
    for (raw, name) in loader_aliases {
        let name = kuna_decomp::kuna_symbolnamebound::bound_scope_path(&name, "::").into_owned();
        let vma = prog.thumb_normalized(raw);
        prog.loader_aliases.entry(vma).or_default().push(name);
    }
    for (raw, import) in stub_imports {
        let vma = prog.thumb_normalized(raw);
        prog.stub_imports.insert(vma, import);
    }
    prog.loader_records = loader_records;
    prog.pending_entry_thumb = entry_thumb_walk;
    // (kuna) A Cortex-M core's device regions are volatile; painted before the
    // symbols are mapped so a symbol over a register takes the property.
    if cortexm_device {
        let mapped = prog.sections();
        kuna_analysis::loader::kuna_cortexmdevice::paint_volatile(prog.arch_mut(), &code_space, &mapped);
    }
    // conf->readLoaderSymbols("::"): install the ELF symbols as FunctionSymbols.
    // The deferred analysis commit at `read symbols` REQUIRES this to have run
    // first (no-return/callfixup address+name resolution finds the funcsyms).
    prog.read_loader_symbols()?;
    for (entry, decl) in svc_prototypes {
        let addr = Address::new(Rc::clone(&code_space), entry);
        crate::assertions::seed_svc(&mut prog, addr, decl)
            .map_err(|e| KunaError::lowlevel(format!("NSO service {decl}: {e}")))?;
    }

    // Apply the collected read-only ranges now that prog owns the architecture.
    apply_readonly_ranges(&mut prog, &readonly_ranges);

    // (kuna `dynrelocs`) ... and hand the foldable subset of them to the engine.
    // Sorted so `GlobalContainer::dynreloc_const_contains` can binary-search.
    {
        let mut ranges = dynreloc_const;
        ranges.sort_unstable();
        prog.arch_mut().dynreloc_const = std::rc::Rc::new(ranges);
    }
    prog.arch_mut().plt_local = std::rc::Rc::new(plt_local);

    // (kuna `litpoolconst`) ... and the executable read-only regions the in-code
    // literal pools live in. Already sorted, disjoint and merged by
    // `code_const_ranges`, so `GlobalContainer::litpool_const_contains` can
    // binary-search.
    prog.arch_mut().litpool_const = std::rc::Rc::new(litpool_const);
    prog.arch_mut().eh_sections = Some(std::rc::Rc::new(eh_sections));
    if let Some(layout) = eh_frame_layout {
        let probe = stated_stack_probe(&prog.arch().archid, prog.arch().translate().loader_rc(), layout, eh_entry);
        prog.arch_mut().kuna_stated_stack = probe;
    }
    prog.loader_max_size = func_sizes.iter().map(|&(_, size)| size).max().unwrap_or(0);
    prog.arch_mut().func_sizes = std::rc::Rc::new(func_sizes);

    // (kuna `globalref`) ... and the sections a program's data objects live in.
    prog.arch_mut().globalref_ranges = std::rc::Rc::new(globalref_ranges);
    prog.arch_mut().globalref_flash = std::rc::Rc::new(globalref_flash);
    prog.arch_mut().section_table = section_table;
    // (kuna `cstringconst`) ... and the sections that hold only string literals.
    prog.arch_mut().cstring_ranges = std::rc::Rc::new(cstring_ranges);

    // NB: the analysis-pass facts are committed later, gated, in
    // `commit_analysis_passes` (called from `IfcReadSymbols`), after the per-pass
    // `--option` flags are applied. See `ConsoleProgram::pending_analysis`.
    Ok(prog)
}

/// Commit a merged [`kuna_analysis::pass::AnalysisOutput`] into the engine's
/// symbol/type tables — the kuna-console side of the kuna-analysis pass boundary.
///
/// Each fact is **additive** (only adds knowledge) and **idempotent** against the
/// funcsym stream `read_loader_symbols` already committed (the `find_function`
/// overlap check no-ops a duplicate). Bound to the real-ELF path; the XML
/// `<binaryimage>` path never produces an `AnalysisOutput`, so this never runs
/// there. See `docs/missing-analyses.md` for the per-fact-kind API rationale.
/// Bind each fact's function to its named prototype model, recovering its
/// parameters and those of every direct call to it under that model. A model
/// the registry does not hold is a silent no-op.
fn commit_model_facts(
    prog: &mut ConsoleProgram,
    code_space: &Rc<AddrSpace>,
    facts: &[kuna_analysis::pass::ModelFact],
) {
    if facts.is_empty() {
        return;
    }
    let mut models = (*prog.arch().loader_proto_models).clone();
    for fact in facts {
        let Some(model) = prog.arch().get_model(fact.model).cloned() else { continue };
        let model = if let Some(inputs) = &fact.leaf_stack_inputs {
            let Some(limit) = inputs.proven_limit(prog.arch(), fact.func_addr) else { continue };
            let Some(bounded) = model.kuna_bound_stack_inputs(limit) else { continue };
            Rc::new(bounded)
        } else {
            model
        };
        models.insert((code_space.get_index(), fact.func_addr), model);
    }
    prog.arch_mut().loader_proto_models = Rc::new(models);
}

/// Park each fact as an unlocked input hint on its function's entry, the
/// register resolved through the language (one it does not define is a silent
/// no-op). A function already hinted keeps the hints it has.
fn commit_input_hints(
    prog: &mut ConsoleProgram,
    code_space: &Rc<AddrSpace>,
    facts: &[kuna_analysis::pass::InputHintFact],
) {
    let mut hints: std::collections::BTreeMap<Address, Vec<kuna_decomp::kuna_inputhints::InputHint>> =
        std::collections::BTreeMap::new();
    for fact in facts {
        let Ok(loc) = prog.arch().get_register_varnode(fact.reg.as_bytes()) else {
            continue;
        };
        let Some(space) = loc.space.clone() else { continue };
        let entry = Address::new(Rc::clone(code_space), fact.func_addr);
        hints.entry(entry).or_default().push(kuna_decomp::kuna_inputhints::InputHint {
            addr: Address::new(space, loc.offset),
            size: loc.size as i32,
            name: fact.name.clone(),
            ct: fact.type_.clone(),
        });
    }
    for (entry, list) in hints {
        prog.arch_mut().loader_input_hints.entry(entry).or_insert_with(|| Rc::new(list));
    }
}

/// (kuna) Whether two declarations state the same input count, variadic slot and
/// return type as printed: each is built from its own debug entry, so their types
/// are never one object.
fn same_prototype_shape(arch: &Architecture, a: &PrototypePieces, b: &PrototypePieces) -> bool {
    let returned = |pieces: &PrototypePieces| pieces.outtype.as_ref().map(|ty| exported_type_name(arch, ty));
    a.intypes.len() == b.intypes.len()
        && a.first_var_arg_slot == b.first_var_arg_slot
        && returned(a) == returned(b)
}

/// (kuna) Park each DWARF prototype on its entry and name the debug information
/// as its source. Where functions folded onto one entry disagree on its shape,
/// the last one stays parked and none is stated.
fn park_dwarf_prototypes(
    prog: &mut ConsoleProgram,
    code_space: &Rc<AddrSpace>,
    prototypes: Vec<(u64, PrototypePieces)>,
) {
    let mut disputed = BTreeSet::new();
    for (addr, pieces) in prototypes {
        let a = Address::new(Rc::clone(code_space), addr);
        let arch = prog.arch_mut();
        if let Some((held, PrototypeSource::DebugInfo)) = arch.symboltab.stated_prototype(&a) {
            if !same_prototype_shape(arch, held, &pieces) {
                disputed.insert(addr);
            }
        }
        arch.set_function_prototype_pieces_at(&a, pieces);
        if !disputed.contains(&addr) {
            arch.symboltab.state_prototype_source(&a, PrototypeSource::DebugInfo);
        }
    }
}

/// (kuna) Whether `pieces`, bound to an address, are the library function's own
/// declaration: a built-in table's, not an intrinsic's or a composed helper's.
/// The table lists the four values glibc's `ptrace` reads, but its declaration
/// is `(request, ...)`.
fn declares_import(pieces: &PrototypePieces) -> bool {
    pieces.kuna_library_table && pieces.name != "ptrace"
}

/// Several symbol spellings may share storage. Keep the loader's first
/// record at each address, including its binding and undefined flag.
fn relocation_lookup<'a>(
    records: &'a [kuna_analysis::loader::reloc_object::RelocSymbolInfo],
) -> impl Fn(u64) -> Option<&'a kuna_analysis::loader::reloc_object::RelocSymbolInfo> + 'a {
    let mut by_address = HashMap::new();
    if records.len() > 8 {
        by_address.reserve(records.len());
        for info in records {
            by_address.entry(info.vma).or_insert(info);
        }
    }
    move |addr| {
        if by_address.is_empty() {
            records.iter().find(|info| info.vma == addr)
        } else {
            by_address.get(&addr).copied()
        }
    }
}

/// Read the first name at an address and the first origin for that exact
/// spelling. Merging analyzer outputs does not guarantee sorted addresses.
fn entry_name_lookup<'a>(
    names: &'a [(u64, String)],
    sources: &'a [(u64, String, NameSource)],
) -> impl Fn(u64) -> Option<(&'a str, NameSource)> + 'a {
    let mut by_address = HashMap::new();
    if !names.is_empty() && names.len() + sources.len() > 8 {
        by_address.reserve(names.len());
        for (addr, name) in names {
            by_address.entry(*addr).or_insert((name.as_str(), None));
        }
        for (addr, name, source) in sources {
            if let Some((chosen, origin)) = by_address.get_mut(addr) {
                if *chosen == name.as_str() && origin.is_none() {
                    *origin = Some(*source);
                }
            }
        }
    }
    move |addr| {
        if by_address.is_empty() {
            let (_, name) = names.iter().find(|(a, _)| *a == addr)?;
            let source = sources.iter().find(|(a, n, _)| *a == addr && n == name);
            Some((name.as_str(), source.map_or(NameSource::Composed, |s| s.2)))
        } else {
            let &(name, source) = by_address.get(&addr)?;
            Some((name, source.unwrap_or(NameSource::Composed)))
        }
    }
}

fn commit_analysis_output(
    prog: &mut ConsoleProgram,
    code_space: &Rc<AddrSpace>,
    out: kuna_analysis::pass::AnalysisOutput,
    zero_size_data_names: Vec<String>,
) -> KunaResult<()> {
    use kuna_analysis::pass::SymKind;

    let num_spaces = prog.arch().manage().num_spaces();

    // 0. (kuna `cppproto`) The DWARF C++ arm's facts, stashed apart by the
    //    producing pass: they fold into the normal symbol/local streams below and
    //    their address-keyed prototypes are applied at step 5a.
    let mut out = out;
    out.apply_mips_import_declarations();
    for &entry in &out.mips_import_declarations.entries {
        prog.arch_mut().symboltab.clear_library_prototype_at(&Address::new(Rc::clone(code_space), entry));
    }
    prog.mips_library_vetoes.append(&mut out.mips_import_declarations.entries);
    if let Some(entry) = out.go_chanrecv2 {
        prog.arch_mut().go_chanrecv2 = Some(entry);
    }
    if !out.case_entries.is_empty() || !out.interior_entries.is_empty() {
        let cases: std::collections::BTreeSet<u64> =
            out.case_entries.iter().chain(&out.interior_entries).copied().collect();
        out.entries.retain(|e| !cases.contains(e));
    }
    for slot in std::mem::take(&mut out.ppc32_pic_slots) {
        prog.arch_mut().ppc32_pic_imports.insert(slot.address, slot);
    }
    let cpp = std::mem::take(&mut out.cpp_dwarf);
    kuna_analysis::dwarf::merge_cpp_symbols(&mut out.symbols, cpp.symbols);
    out.locals.extend(cpp.locals);
    out.cpp_dwarf.prototypes = cpp.prototypes;
    let go_prototypes = if prog.arch().analysis_godwarfsig {
        out.go_dwarf.iter()
            .flat_map(|facts| facts.materialize(prog.arch(), &out.go_pointer_methods))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    out.go_dwarf.clear();
    out.symbols.extend(go_prototypes.iter().map(|fact| kuna_analysis::pass::SymFact {
        addr: fact.entry, name: fact.pieces.name.clone(), kind: SymKind::Function,
        origin: match &fact.raw_name {
            Some(raw) => NameOrigin::spelled(NameSource::DebugInfo, &fact.pieces.name, raw),
            None => NameOrigin::new(NameSource::DebugInfo),
        },
    }));
    // 0a'. (kuna `swiftobjcthunk`) Off, every function the Swift metadata
    //      pass named after an `@objc` member takes its positional name back.
    let positional = std::mem::take(&mut out.swift_positional_names);
    if !prog.arch().analysis_swiftobjcthunk && !positional.is_empty() {
        let back: HashMap<u64, (String, String)> =
            positional.into_iter().map(|(addr, member, slot)| (addr, (member, slot))).collect();
        // The positional name is one the Swift metadata pass composes.
        let rename = |addr: u64, name: &mut String, origin: &mut NameOrigin| {
            if let Some((_, slot)) = back.get(&addr).filter(|(member, _)| member == name) {
                *name = slot.clone();
                *origin = NameOrigin::new(NameSource::Composed);
            }
        };
        out.symbols.iter_mut().for_each(|s| rename(s.addr, &mut s.name, &mut s.origin));
        out.fid_names.iter_mut().for_each(|f| rename(f.addr, &mut f.name, &mut f.origin));
    }
    // 0b. (kuna `swifttypes`) The Swift type-layout arm's facts, the same
    //     deferred shape: on, the typed metadata records and the accessor
    //     prototypes fold into their streams (the register-pinned parameters
    //     are parked at step 7b); off, all three are dropped.
    // 0a. (kuna `valuewitness`) The value witness functions' names and
    //     prototypes, and the tables typed beside the static ones: on, they
    //     fold into their streams; off, they are dropped.
    let witnesses = std::mem::take(&mut out.swift_witnesses);
    if prog.arch().analysis_valuewitness {
        out.symbols.extend(witnesses.names);
        out.prototypes_at.extend(witnesses.prototypes);
        if prog.arch().analysis_swifttypes {
            out.typed_data.extend(witnesses.typed_data);
        }
    }
    if prog.arch().analysis_swifttypes {
        let swift = std::mem::take(&mut out.swift_types);
        out.typed_data.extend(swift.typed_data);
        out.prototypes.extend(swift.prototypes);
        out.swift_types.param_locks = swift.param_locks;
        if prog.arch().analysis_swiftcall {
            out.swift_types.models = swift.models;
            out.swift_types.input_hints = swift.input_hints;
            out.swift_types.no_self = swift.no_self;
            out.swift_types.regs = swift.regs;
        }
    } else {
        out.swift_types = Default::default();
    }
    // (kuna `swifthelpers`) The Swift helper arm's facts, the same deferred
    // shape: on, they fold into their streams; off, they are dropped.
    let helpers = std::mem::take(&mut out.swift_helpers);
    if prog.arch().analysis_swifthelpers {
        out.symbols.extend(helpers.symbols);
        out.fid_names.extend(helpers.fid_names);
        out.typed_data.extend(helpers.typed_data);
        out.prototypes_at.extend(helpers.prototypes_at);
    }
    // 0c. (kuna `gotypeglobals`) A Go image's `_type` descriptors as named,
    //     typed data globals, the same deferred shape: on, they fold into the
    //     typed-data stream and commit at arm 4b (`type:main.Point` of shell
    //     `go.typedesc`, `typelock|namelock`); off, they are dropped whole and
    //     the image renders exactly what the `gotypes` provider alone renders.
    if prog.arch().analysis_go_type_globals {
        let descriptors = std::mem::take(&mut out.go_type_globals);
        out.typed_data.extend(descriptors);
        let itabs = std::mem::take(&mut out.go_itabs);
        out.symbols.extend(itabs);
    } else {
        out.go_type_globals = Vec::new();
        out.go_itabs = Vec::new();
    }
    // 0a. (kuna `cppsig`) The demangled-signature arm's prototypes. Same deferred
    //     shape as `cppproto` above, but the gate is three-valued, so the mode
    //     selects WHICH certainty tiers survive: `proven` only the prototypes the
    //     mangling entails, `inferred` those plus the class-evidence inferences,
    //     `off` neither.
    let cppsig_mode = prog.arch().analysis_cppsig;
    let (msvc_byval, msvc_builders) = if cppsig_mode.enabled() {
        (std::mem::take(&mut out.cpp_sig.msvc_byval), std::mem::take(&mut out.cpp_sig.msvc_builders))
    } else {
        (Vec::new(), Vec::new())
    };
    let cppsig_protos = if cppsig_mode.enabled() {
        kuna_analysis::demangle::kuna_cppsig::select(
            std::mem::take(&mut out.cpp_sig),
            cppsig_mode.inferred(),
        )
    } else {
        Vec::new()
    };
    let out = out;
    let signature_names =
        kuna_signature_names::SignatureNames::collect(prog, &out, zero_size_data_names);

    // Keep lookup identities even when richer debug information wins the map;
    // a spelling shared by several objects resolves to its lowest address. A
    // data import is looked up by the name of the `externref` slot holding it.
    let externref_slots: std::collections::HashSet<u64> = out.externref.iter().map(|&(first, _)| first).collect();
    let aliases: Vec<(String, u64)> = prog
        .loader_data_objects
        .iter()
        .map(|(address, name, _)| (name.clone(), *address))
        .chain(prog.loader_data_lookup_names.iter().map(|(address, name)| (name.clone(), *address)))
        .chain(out.symbols.iter().filter(|s| s.kind == SymKind::Data).map(|s| (s.name.clone(), s.addr)))
        .chain(out.data_objects.iter().map(|d| (d.name.clone(), d.addr)))
        .chain(out.typed_data.iter().map(|d| (d.name.clone(), d.addr)))
        .chain(
            out.import_slot_names
                .iter()
                .filter(|(slot, _)| externref_slots.contains(slot))
                .map(|(slot, name)| (name.clone(), *slot)),
        )
        .collect();
    for (name, address) in aliases {
        let slot = prog.data_name_aliases.entry(name).or_insert(address);
        *slot = (*slot).min(address);
    }

    let mut data_names = crate::kuna_dataidentifiers::Names::new(
        prog.symbols.iter().map(|s| s.name.clone())
            .chain(prog.loader_data_objects.iter().map(|(_,name,_)| name.clone()))
            .chain(prog.global_data_symbols().into_iter().map(|(name,_,_)| name))
            .chain(out.symbols.iter().map(|s| s.name.clone()))
            .chain(out.data_objects.iter().map(|d| d.name.clone()))
            .chain(out.typed_data.iter().map(|d| d.name.clone())),
        kuna_decomp::kuna_symbolnamechars::symbolnamechars_mode()
            == kuna_decomp::kuna_symbolnamechars::NameChars::Ident,
    );

    // 0b. (kuna `libctypes glibc`) The load-time target decision, carried to the
    //     one consumer that runs with the object file out of reach
    //     (`seed_declared_libc_prototype`). Set unconditionally so a second
    //     `load file` of a foreign-arch image clears what the first established.
    prog.libctypes_glibc = out.libctypes_glibc;
    prog.libctypes_refused = out.libctypes_refused;
    prog.libctypes_lp64_portable = out.libctypes_lp64_portable;
    prog.libctypes_lp64_opaque = out.libctypes_lp64_opaque;
    prog.libctypes_bionic_aarch64 = out.libctypes_bionic_aarch64;
    prog.arch_mut().image_sdk_types = out.sdk_types;
    prog.arch_mut().sdk_constants = out.sdk_types.then_some(kuna_analysis::protos::kuna_wintypes::constants_line as _);
    prog.arch_mut().sdk_prototype = out.sdk_types.then_some(kuna_analysis::protos::kuna_wintypes::API);
    prog.arch_mut().wintypes_constants =
        kuna_decomp::kuna_wintypes::wintypes_mode() == kuna_decomp::kuna_wintypes::Mode::Constants;

    // 0c. (kuna `objc`) The Objective-C reference slots the `objc` pass
    //     reported constant: painted `Varnode::readonly` like 1b below AND added to
    //     the `dynrelocs` foldable set, so `ActionVarnodeProps` folds a load through
    //     a selref/classref/superref without the program-wide `option readonly`.
    //     Painted BEFORE the slots' own `selRef_`/`classRef_` symbols are mapped at
    //     1a: `Scope::addMap` copies the range property into the SymbolEntry, and
    //     the per-function snapshot reads the symbol's flags.
    //     `objcivars` gates the ivar offset variables the same way.
    let ivars_on = prog.arch().analysis_objcivars;
    let const_on = |gate: kuna_analysis::pass::ConstGate| match gate {
        kuna_analysis::pass::ConstGate::ObjcRefs => true,
        kuna_analysis::pass::ConstGate::ObjcIvars => ivars_on,
    };
    if out.const_ranges.iter().any(|r| const_on(r.gate)) {
        let mut ranges = prog.arch().dynreloc_const.as_ref().clone();
        for r in out.const_ranges.iter().filter(|r| const_on(r.gate)) {
            let begin = Address::new(Rc::clone(code_space), r.first);
            let end = Address::new(Rc::clone(code_space), r.last_open);
            prog.arch_mut().symboltab.set_property_range(
                kuna_decomp::varnode::varnode_flags::readonly,
                &begin,
                &end,
            );
            ranges.push((r.first, r.last_open - 1));
        }
        ranges.sort_unstable();
        prog.arch_mut().dynreloc_const = Rc::new(ranges);
    }

    // 1. Extra symbols a pass discovered. Function symbols install like the
    //    funcsym stream (idempotent); Data symbols (typed string/data objects)
    //    land via add_symbol_mapped. (No pass emits these yet in this increment;
    //    the commit path is wired so the string/entry passes plug in cleanly.)
    for s in &out.symbols {
        let addr = Address::new(Rc::clone(code_space), s.addr);
        match s.kind {
            SymKind::Function => {
                let type_code = prog.arch().types().get_type_code()?;
                let min_size = prog.arch().min_funcsymbol_size;
                {
                    let arch = prog.arch_mut();
                    let (scope, base) = arch
                        .symboltab
                        .find_create_scope_from_symbol_name(&s.name, "::", None, num_spaces)?;
                    match arch.symboltab.find_function(scope, &addr) {
                        None => {
                            arch.symboltab.add_function(scope, &addr, &base, min_size, type_code)?;
                        }
                        // A slot-index name only says which vtable slot the function
                        // fills; a real name a later pass recovers replaces it.
                        Some(sym) if replaces_slot_name(&s.name, &arch.symboltab.symbol(sym).name) => {
                            arch.symboltab.rename_symbol(sym, &base)?;
                        }
                        Some(_) => {}
                    }
                }
                prog.register_overload(&s.name, addr, s.origin.clone());
            }
            SymKind::Data => {
                let name = data_names.name(&s.name, s.addr);
                let arch = prog.arch_mut();
                let (scope, base) = arch
                    .symboltab
                    .find_create_scope_from_symbol_name(&name, "::", None, num_spaces)?;
                // Untyped data object (a typed string symbol carries its char[N]
                // type through a dedicated fact added with the string pass).
                let ct = arch.types().get_type_code()?;
                let (sid, _) =
                    arch.symboltab.add_symbol_mapped(scope, &base, ct, &addr, &Address::new_invalid())?;
                arch.symboltab
                    .set_attribute(sid, kuna_decomp::varnode::varnode_flags::namelock);
                prog.analysis_data_names.push(DataSymbolRecord {
                    addr: s.addr,
                    origin: s.origin.clone().rewritten(&s.name, &name),
                    name: name.into_owned(),
                    size: None,
                    binding: None,
                    loader_alias: false,
                });
            }
        }
    }

    // 1-. (kuna `elfgotimports`) The import a loader import slot holds. A
    //     `FunctionSymbol` in the symbol table, exactly as the format's own import
    //     names are, so `query_function` resolves a read or a call through the slot;
    //     but not registered in the function inventory, because the slot is a
    //     pointer word, not a function.
    for (slot, name) in &out.import_slot_names {
        let addr = Address::new(Rc::clone(code_space), *slot);
        let type_code = prog.arch().types().get_type_code()?;
        let min_size = prog.arch().min_funcsymbol_size;
        let arch = prog.arch_mut();
        let (scope, base) = arch.symboltab.find_create_scope_from_symbol_name(name, "::", None, num_spaces)?;
        if arch.symboltab.find_function(scope, &addr).is_none() {
            arch.symboltab.add_function(scope, &addr, &base, min_size, type_code)?;
            // The producers (`machodataslots`, `elfgotimports`) name a slot for
            // the import its binding states, as the loader's record of the slot
            // does; the record keeps the table's spelling.
            let slots = &prog.loader_records.import_slots;
            let stated = slots.binary_search_by_key(slot, |s| s.addr).ok().and_then(|i| slots[i].import.as_ref());
            if let Some((_, origin)) = stated.filter(|(stated, _)| stated == name) {
                prog.unrecorded_names.insert(*slot, origin.clone());
            }
        }
    }
    let code_space_index = code_space.get_index();
    prog.arch_mut().data_import_slots.extend(out.data_import_slots.iter().map(|&slot| (code_space_index, slot)));
    prog.arch_mut().function_import_slots.extend(out.function_import_slots.iter().map(|&slot| (code_space_index, slot)));

    // 1a. Named data globals with a known byte size (`out.data_objects`, the DWARF
    //     top-level variables). Mapped into the global scope with an
    //     `undefined<size>` type so a memory access of the object's storage
    //     (`mov [max_width], eax`) queries `queryContainer(addr, size)` and finds a
    //     covering SymbolEntry — the ActionNameVars global-scope query then binds the
    //     name, rendering `max_width` instead of `dat_<addr>`. A plain `SymFact{Data}`
    //     is installed with a size-1 code type, which only covers a 1-byte access, so
    //     multi-byte globals (`int`/`char*`) were left unnamed. Matches IDA Pro /
    //     Ghidra, which name data globals from the symbol table. `namelock` keeps the
    //     name; the `undefined<size>` type is NOT typelocked, so type propagation still
    //     infers the object's real type from its uses. A synthetic-`namelock` symbol
    //     is skipped where the address already carries a function or a covering data
    //     Symbol (a string `s_<addr>` or a hand-`map addr`ed global must not be
    //     shadowed) — the same guard the string-literal placement uses.
    //     The extent is clamped into the type factory's `int4` domain exactly as
    //     arm 4a does. This arm cannot actually overflow — `d.size` is produced
    //     from a `Datatype::get_size()`, itself an `int4`, and filtered to `>= 1`
    //     (`analyzers/dwarf/mod.rs`), so it already lives in `1..=int4::MAX` —
    //     but the two arms must not differ in shape, or the safe one reads as an
    //     endorsement of the unsafe one.
    for d in &out.data_objects {
        let addr = Address::new(Rc::clone(code_space), d.addr);
        let occupied = {
            let arch = prog.arch();
            match arch.symboltab.get_global_scope() {
                Some(global) => {
                    arch.symboltab.find_function(global, &addr).is_some()
                        || arch
                            .symboltab
                            .find_container(global, &addr, 1, &Address::new_invalid())
                            .is_some()
                }
                None => false,
            }
        };
        if occupied {
            continue;
        }
        let ct = prog
            .arch()
            .types()
            .get_base(
                d.size.clamp(1, int4::MAX as u32) as int4,
                kuna_decomp::dtype::type_metatype::TYPE_UNKNOWN,
            )?;
        let name = data_names.name(&d.name, d.addr);
        let arch = prog.arch_mut();
        let (scope, base) =
            arch.symboltab.find_create_scope_from_symbol_name(&name, "::", None, num_spaces)?;
        let (sid, _) =
            arch.symboltab.add_symbol_mapped(scope, &base, ct, &addr, &Address::new_invalid())?;
        arch.symboltab.set_attribute(sid, kuna_decomp::varnode::varnode_flags::namelock);
        prog.analysis_data_names.push(DataSymbolRecord {
            addr: d.addr,
            origin: d.origin.clone().rewritten(&d.name, &name),
            name: name.into_owned(),
            size: Some(u64::from(d.size)),
            binding: None,
            loader_alias: false,
        });
    }

    // 1b. Extra read-only address ranges a pass discovered (`out.readonly`) — e.g.
    //     the MSVC RTTI vftable slot arrays (`rtti` R3). OR `Varnode::readonly`
    //     over each `[first, last_open)` range in the symbol-table property map, the
    //     same `symboltab->setPropertyRange(Varnode::readonly, *iter)` the loader's
    //     section-derived read-only ranges use (bootstrap_program). With `option
    //     readonly` on this lets a load of a vtable slot fold to its constant; the
    //     ranges are additive and only ever WIDEN the read-only set. PE `.rdata` is
    //     already read-only from its section flags, so this is belt-and-suspenders
    //     there; it is load-bearing for any pass that marks a range the loader did
    //     not. Empty on every default run (only the gated real-binary passes emit).
    for &(first, last_open) in &out.readonly {
        let begin = Address::new(Rc::clone(code_space), first);
        let end = Address::new(Rc::clone(code_space), last_open);
        prog.arch_mut().symboltab.set_property_range(
            kuna_decomp::varnode::varnode_flags::readonly,
            &begin,
            &end,
        );
    }

    // 1c. (kuna) External-reference address ranges (`out.externref`) — the PE IAT
    //     or typed Mach-O symbol-pointer slots `peimportcall` reports. OR `Varnode::externref`
    //     over each `[first, last_open)` range in the same symbol-table property map,
    //     which `Scope::queryProperties` folds into every global Varnode covering the
    //     range. That one flag is what `ActionDeindirect`'s `queryExternalRefFunction`
    //     arm requires (`isPersist() && isExternalRef()`) before it will resolve a
    //     CALLIND through the slot to the import FunctionSymbol registered there — the
    //     kuna stand-in for Ghidra's `ExternRefSymbol` (`Scope::addExternalRef`), which
    //     the port never carried. Empty on other formats and whenever the gate is off.
    for &(first, last_open) in &out.externref {
        let begin = Address::new(Rc::clone(code_space), first);
        let end = Address::new(Rc::clone(code_space), last_open);
        prog.arch_mut().symboltab.set_property_range(
            kuna_decomp::varnode::varnode_flags::externref,
            &begin,
            &end,
        );
    }

    // 2. Discovered entry points (stripped targets): name + add_function +
    //    register_symbol (the `map function` recipe).
    //
    //    Naming: an entry that carries a Ghidra-faithful name in the `entry_names`
    //    overlay (the dynamic INIT/FINI array elements — `_INIT_<i>` / `_FINI_<i>`,
    //    and the single `_DT_INIT`/`_DT_FINI`, per `ElfProgramBuilder`) is named
    //    with it; every other discovered VMA falls back to the generic
    //    `name_function` (`sub_<addr>`), exactly as before.
    //
    //    The idempotence probe resolves ACROSS SCOPES (C++ `Scope::queryFunction`
    //    spans the scope tree), which is what lets a real `.symtab`/`.dynsym` name
    //    win on a non-stripped binary. A scope-local probe only ever saw the GLOBAL
    //    scope (the synthetic `sub_<addr>`/`_INIT_<i>` names carry no `::`), so a
    //    demangled C++ callee living in a namespace scope — `Account::deposit` in
    //    scope `Account` — looked absent and a duplicate generic FunctionSymbol was
    //    installed in GLOBAL alongside it. `find_function_across_scopes` searches
    //    global first, so that duplicate then shadowed the real name at every call
    //    site and the printer rendered `sub_<addr>` (DIV-59).
    // (kuna `lazyfuncs`) On, an entry keeps its NAME but no `Function` is created here.
    let lazy_funcs = prog.arch().analysis_lazyfuncs;
    let jump_thunks = if prog.arch().analysis_thunknames {
        kuna_thunknames::jump_thunks(prog.arch(), code_space, &out.entries)
    } else {
        Default::default()
    };
    let eager = if lazy_funcs {
        let mut eager = crate::kuna_lazyfuncs::fact_entries(&out);
        let named_thunks = kuna_thunknames::thunks_to(&jump_thunks, &eager);
        eager.extend(named_thunks);
        eager
    } else {
        std::collections::HashSet::new()
    };
    if lazy_funcs {
        let starts: Vec<u64> = out.entries.iter().copied().filter(|v| !eager.contains(v)).collect();
        prog.arch_mut().set_lazy_entry_starts(starts);
    }
    let named_placeholders: std::collections::HashSet<u64> = if lazy_funcs {
        prog.symbols.iter().filter_map(|s| {
            u64::from_str_radix(s.name.strip_prefix("sub_")?, 16).ok()
        }).collect()
    } else {
        std::collections::HashSet::new()
    };
    let entry_name = entry_name_lookup(&out.entry_names, &out.entry_name_sources);
    for &vma in &out.entries {
        if lazy_funcs && !eager.contains(&vma) && prog.arch().name_style_angr
            && !named_placeholders.contains(&vma) && prog.thumb_normalized(vma) == vma
        {
            prog.anonymous_entries.push((vma, next_revision()));
            continue;
        }
        let addr = Address::new(Rc::clone(code_space), vma);
        // An `entry_names` name is one an analysis composes (`_INIT_<n>`, `main`
        // found from the start code) unless `entry_name_sources` states its
        // source (`machomain`'s `LC_MAIN` convention); the rest are placeholders.
        let (name, origin) = entry_name(vma)
            .map(|(name, source)| (name.to_owned(), NameOrigin::new(source)))
            .unwrap_or_else(|| (prog.arch().name_function(&addr), NameOrigin::new(NameSource::Placeholder)));
        let type_code = prog.arch().types().get_type_code()?;
        let min_size = prog.arch().min_funcsymbol_size;
        if !lazy_funcs || eager.contains(&vma) {
            let arch = prog.arch_mut();
            if arch.symboltab.find_function_across_scopes(&addr).is_none() {
                let (scope, base) = arch
                    .symboltab
                    .find_create_scope_from_symbol_name(&name, "::", None, num_spaces)?;
                arch.symboltab.add_function(scope, &addr, &base, min_size, type_code)?;
            }
        }
        prog.register_symbol(&name, addr, origin);
    }

    drop(entry_name);
    prog.anonymous_entries.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
    prog.anonymous_entries.dedup_by_key(|entry| entry.0);
    prog.anonymous_symbols.take();
    prog.symbols.revision = next_revision();

    // The listed names that prove nothing, which the flow-time name match skips.
    prog.arch_mut().returning_names.extend(&out.returning_names);

    // 3. No-return functions: resolve each matched function and set the no-return
    //    flag (the batch form of OptionNoReturn::apply). A fact with no matching
    //    function is the faithful no-op — Ghidra only iterates existing symbols.
    //
    //    Resolution is by **address** (find_function_across_scopes, the same
    //    cross-scope resolver the call resolver uses): the address is the stable
    //    key. The demangle pass renames the funcsym before it is installed, so a
    //    mangled C++ no-return symbol (`_ZSt9terminatev`) is installed as
    //    `std::terminate` in scope `std` — a name lookup of the raw mangled string
    //    would miss it, but the funcsym is still at the same address the no-return
    //    scan saw. The name path is the fallback for an import that exists only as
    //    a differently-addressed PLT stub (e.g. when the scan's `.dynsym` address
    //    is 0 / unmapped but the PLT-named FunctionSymbol resolves by name).
    //    NOTE: the public Database method, NOT the private
    //    Architecture::set_function_no_return.
    let mut nr = out.noreturn.clone();
    nr.sort_by(|a, b| (a.addr, &a.name).cmp(&(b.addr, &b.name)));
    nr.dedup();
    for fact in &nr {
        // Address path (preferred): resolves a demangled/namespaced funcsym.
        let by_addr = if fact.addr != 0 {
            let addr = Address::new(Rc::clone(code_space), fact.addr);
            prog.arch().symboltab.find_function_across_scopes(&addr).map(|(sid, _)| sid)
        } else {
            None
        };
        let sid = match by_addr {
            Some(sid) => Some(sid),
            // Name fallback: an import with no function installed at `fact.addr`
            // (e.g. an undefined-address `.dynsym` entry whose only installed
            // FunctionSymbol is the PLT stub, resolved by its installed name).
            None => prog.arch().query_global_function(&fact.name).ok(),
        };
        if let Some(sid) = sid {
            if kuna_analysis::noreturn_propagate::tracing() {
                eprintln!("noreturn-fact {:#x} {}", fact.addr, fact.name);
            }
            prog.arch_mut().symboltab.set_function_no_return(sid, true);
        }
    }
    // (kuna `noreturn_propagate`) The functions a no-return rule refused and no
    // fact concluded keep the default, and their render says why.
    let mut refused = std::collections::BTreeMap::new();
    for refusal in &out.noreturn_refusals {
        let addr = Address::new(Rc::clone(code_space), refusal.addr);
        if !prog.arch().symboltab.function_is_no_return_across_scopes(&addr) {
            refused.entry(refusal.addr).or_insert(refusal.reason);
        }
    }
    if kuna_analysis::noreturn_propagate::tracing() {
        for (addr, reason) in &refused {
            eprintln!("noreturn-refused {addr:#x} {reason}");
        }
    }
    prog.arch_mut().noreturn_refusals = refused;
    // (kuna `elfgotimports`) The import slots now no-return, so the flow makes a
    // call through one direct (`kuna_msvcimportcall::noreturn_import_slot`).
    for (slot, _) in &out.import_slot_names {
        let addr = Address::new(Rc::clone(code_space), *slot);
        if prog.arch().symboltab.function_is_no_return_across_scopes(&addr) {
            prog.arch_mut().noreturn_import_slots.insert((code_space.get_index(), *slot));
        }
    }

    // 3a'. (kuna, Ghidra-gap) Stash the `call error(nonzero,…)` prune list on the arch
    //      so flow applies a site-local no-return halt (prunes the
    //      fall-through Ghidra also prunes). Empty unless the Listing + `noreturn_error`
    //      are on, so the datatest/console parity paths (no Listing) are unaffected.
    if !out.no_fallthru_calls.is_empty() {
        let mut sites = out.no_fallthru_calls.clone();
        sites.sort_unstable();
        sites.dedup();
        prog.arch_mut().error_noreturn_callsites = sites;
    }

    // (kuna `callerreads`) Park where each direct call returns to. Empty without
    // the Listing, so the datatest/console parity paths are unaffected.
    if !out.call_returns.is_empty() {
        let mut sites = out.call_returns.clone();
        sites.sort_unstable();
        sites.dedup();
        prog.arch_mut().kuna_call_returns = sites;
    }

    // (kuna `kernelbug`) Park the `__bug_table` sites for the flow, sorted by
    // trap address. Empty on every image without the table.
    if !out.kernel_bugs.is_empty() {
        let mut sites = out.kernel_bugs.clone();
        sites.sort_by_key(|s| s.addr);
        sites.dedup_by_key(|s| s.addr);
        prog.arch_mut().kernel_bug_sites = sites;
    }

    // (kuna `poolextents`) Park the ARM32 literal-pool extents the Listing's
    // trusted instructions prove. Empty without the Listing; `funcboundflow`
    // gates their use at flow time.
    if !out.arm_pool_extents.is_empty() {
        let mut runs = out.arm_pool_extents.clone();
        runs.sort_unstable();
        runs.dedup();
        prog.arch_mut().arm_pool_extents = std::rc::Rc::new(runs);
    }

    // 3a''. (kuna `formatstring static`) Park the per-call-site printf/scanf
    //       prototype overrides the load-time resolver recovered, keyed by the
    //       CONTAINING function so the decompile step can hand exactly this
    //       function's sites to the FIRST drive. Empty unless the Listing and
    //       `formatstring` are both on, so the datatest/console parity paths
    //       (which never build a Listing) are unaffected.
    if !out.format_sites.is_empty() {
        let mut parked: std::collections::BTreeMap<
            u64,
            Vec<kuna_decomp::kuna_formatstring::ParkedFormatSite>,
        > = std::collections::BTreeMap::new();
        for site in &out.format_sites {
            parked.entry(site.func).or_default().push(
                kuna_decomp::kuna_formatstring::ParkedFormatSite {
                    callpoint: site.callpoint,
                    pieces: site.pieces.clone(),
                    format_slot: site.format_slot,
                    format_vma: site.format_vma,
                },
            );
        }
        for sites in parked.values_mut() {
            sites.sort_by_key(|s| s.callpoint);
            sites.dedup_by_key(|s| s.callpoint);
        }
        prog.arch_mut().format_call_overrides = parked;
    }

    // (kuna `pushpadread`) The stack-argument count per format call site, carried
    // for the callee-body probe (not the varargs typing above, so independent of
    // the `formatstring` gate). gcc pushes a format call's stack arguments below
    // an alignment pad, and the probe uses this count to tell the two apart.
    if !out.format_sites.is_empty() {
        let model = prog.arch().default_fp().cloned();
        let stack_idx = prog.arch().manage().get_stack_space().map(|sp| sp.get_index());
        if let (Some(model), Some(stack_idx)) = (model, stack_idx) {
            let mut map: std::collections::BTreeMap<u64, usize> = std::collections::BTreeMap::new();
            for site in &out.format_sites {
                let mut res = Vec::new();
                if model
                    .assign_parameter_storage(
                        &site.pieces,
                        &mut res,
                        true,
                        prog.arch().types(),
                        prog.arch().manage(),
                    )
                    .is_ok()
                {
                    // res[0] is the return; the parameters follow. A parameter
                    // whose storage is in the stack space is a stack argument,
                    // and each takes one 8-byte slot, except an x86-64 `long
                    // double`: two, at a 16-byte boundary. Wider than a slot,
                    // the count is the slots the arguments span.
                    let on_stack: Vec<_> = res
                        .iter()
                        .skip(1)
                        .filter(|p| p.addr.get_space().is_some_and(|sp| sp.get_index() == stack_idx))
                        .map(|p| (p.addr.get_offset(), p.type_.as_ref().map_or(0, |t| t.get_size()) as u64))
                        .collect();
                    let n = if on_stack.iter().any(|&(_, size)| size > 8) {
                        let lo = on_stack.iter().map(|&(at, _)| at).min().unwrap_or(0);
                        let hi = on_stack.iter().map(|&(at, size)| at + size).max().unwrap_or(0);
                        (hi - lo).div_ceil(8) as usize
                    } else {
                        on_stack.len()
                    };
                    map.insert(site.callpoint, n);
                }
            }
            prog.arch_mut().format_stack_args = Rc::new(map);
        }
    }

    // 3b. FID re-identification (the kuna analog of Ghidra's FID identification
    //     analyzer): RENAME a function whose instruction-stream fingerprint matched
    //     a known-library record. Unlike the SymFact arm (step 1) — an idempotent
    //     *add* that no-ops on an already-installed function — FID overwrites the
    //     engine placeholder name of a function that DOES exist. Resolution is by
    //     ADDRESS (`find_function_across_scopes`, the no-return arm's resolver).
    //
    //     A signature can also name a function discovered through an ELF init
    //     or fini array. Registering the new name leaves the composed slot name
    //     available as an alias. A supplied name can have the same spelling.
    //
    //     Metadata names (PDB, ObjC, Swift) go first, so a code-signature guess
    //     (FID, FLIRT) never replaces one. Signature names at one address apply
    //     only when every one of them agrees; FID and FLIRT disagreeing leaves
    //     the placeholder. A held name (`signature_vetoes`, a `fid strict`
    //     match without specific-hash support) joins that check but never
    //     applies alone.
    use kuna_analysis::pass::FidMatch;
    let (mut fids, guesses): (Vec<FidMatch>, Vec<FidMatch>) =
        out.fid_names.iter().cloned().partition(|m| !m.by_signature);
    fids.sort_by(|a, b| (a.addr, &a.name).cmp(&(b.addr, &b.name)));
    fids.dedup();
    let mut by_addr: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
    for m in guesses {
        by_addr.entry(m.addr).or_default().insert(m.name);
    }
    for m in &out.signature_vetoes {
        if let Some(names) = by_addr.get_mut(&m.addr) {
            names.insert(m.name.clone());
        }
    }
    fids.extend(by_addr.into_iter().filter(|(_, names)| names.len() == 1).filter_map(|(addr, names)| {
        let name = names.into_iter().next()?;
        Some(FidMatch { addr, name, by_signature: true, origin: NameOrigin::new(NameSource::Signature) })
    }));
    let mut signature_renames = Vec::new();
    for m in &fids {
        let addr = Address::new(Rc::clone(code_space), m.addr);
        let sid = prog.arch().symboltab.find_function_across_scopes(&addr).map(|(sid, _)| sid);
        if let Some(sid) = sid {
            let current = prog.arch().symboltab.symbol(sid).get_name();
            let array_slot = m.by_signature && is_array_slot_name(current)
                && prog.symbols.lookup_at(current, &addr)
                    .and_then(|s| s.origin.as_ref())
                    .is_some_and(|origin| origin.source == NameSource::Composed);
            if !is_generic_placeholder_name(current) && !array_slot {
                continue;
            }
            if m.by_signature {
                if !signature_names.blocks(prog, m.addr, &m.name) {
                    signature_renames.push((addr, sid, m.name.as_str(), &m.origin));
                }
                continue;
            }
            prog.arch_mut().symboltab.rename_symbol(sid, &m.name)?;
            prog.register_symbol(&m.name, addr, m.origin.clone());
        }
    }
    let contested = kuna_signature_names::contested_addresses(signature_renames.iter().map(
        |(addr, _, name, _)| (prog.thumb_normalized(addr.get_offset()), *name),
    ));
    for (addr, sid, name, origin) in signature_renames {
        if !contested.contains(&prog.thumb_normalized(addr.get_offset())) {
            prog.arch_mut().symboltab.rename_symbol(sid, name)?;
            prog.register_symbol(name, addr, origin.clone());
        }
    }

    // (kuna `crtnames`) The static C runtime, after a name any other source gives.
    kuna_crtnames::commit(prog, code_space, &out.crt_names, &out.crt_known_bodies, &signature_names)?;

    // 3''. Lowest-priority names (`cvftrace`), after every other name source:
    //      only an existing placeholder is renamed, and never to a name that any
    //      function, data symbol or registered alias already uses.
    for m in &out.fallback_names {
        let addr = Address::new(Rc::clone(code_space), m.addr);
        let Some((sid, _)) = prog.arch().symboltab.find_function_across_scopes(&addr) else {
            continue;
        };
        let taken = prog.lookup_symbol(&m.name).is_some()
            || prog.lookup_data_alias(&m.name).is_some()
            || prog.arch().symboltab.get_global_scope().is_some_and(|global| {
                !prog.arch().symboltab.find_by_name(global, &m.name).is_empty()
            });
        if taken || !is_generic_placeholder_name(prog.arch().symboltab.symbol(sid).get_name()) {
            continue;
        }
        prog.arch_mut().symboltab.rename_symbol(sid, &m.name)?;
        prog.register_symbol(&m.name, addr, m.origin.clone());
    }

    // 3'''. (kuna `thunknames`) A placeholder jump thunk takes its target's name
    //       behind `j_`, after every other name source has named the targets.
    let renamed_thunks = kuna_thunknames::commit(prog, code_space, &jump_thunks)?;

    // 4. Detected string literals: place a typelocked `char[len]` data symbol at
    //    each (the kuna analog of `DataUtilities.createData` for an ASCII string),
    //    so the engine+printer render the literal instead of the bare constant.
    //    Ghidra's StringsAnalyzer marks the data and locks its type; the typelock
    //    is what keeps the array char[N] type through type propagation.
    //    (kuna `widestrings`) The 2-byte width rides the same arm: a UTF-16LE
    //    literal gets a `wchar2[N]` (element count `len / 2`) instead of a
    //    `char[N]`, which is what makes the printer emit the `L` prefix and read the
    //    bytes two at a time (`L"ntdll.dll"` rather than `"n"`).
    //
    //    The wide facts are committed FIRST, and the order is the fix rather than a
    //    detail. Against `StringLiteralPass`'s own 1-byte facts the order is
    //    immaterial — a wide unit demands a zero high byte, so five consecutive
    //    1-byte-charset bytes never occur inside a wide run and neither width can
    //    reach the other's address. It matters against `operand_refs`, whose facts
    //    arrive in this same stream and whose run test accepts a SINGLE visible
    //    character: at a wide literal it reads the first unit's low byte and the
    //    high-byte NUL behind it as a complete `char[2]`, which is exactly the
    //    `LoadLibraryW("n")` defect. Whichever fact is planted first wins the
    //    `occupied` guard below, so the width that read the whole literal has to go
    //    first. The stream is dropped entirely when the gate is off — `off` is
    //    byte-identical to the 1-byte markup alone. (kuna `widestrings32`) The
    //    4-byte width (`wchar4[N]`, element count `len / 4`) goes before both on
    //    the same grounds, under its own gate.
    //    (kuna `fatstr`) The length-BOUNDED facts (`strings::kuna_strrecords`,
    //    Rust `&str` records) go before every scanned width: a record states the
    //    literal's exact extent where the NUL scan can only guess a run, and the
    //    occupied-address guard below then retires the glued row the NUL scan
    //    produced for the same address (the measured witness: three adjacent
    //    unterminated literals read back as one 39-byte string). A bounded
    //    fact's `len` is the exact element count — there is no terminator.
    let blob_extents = crate::kuna_blobdata::Extents::new(&out.blobs);
    let wide = if prog.arch().analysis_widestrings { out.wide_strings.as_slice() } else { &[] };
    let wide32 =
        if prog.arch().analysis_widestrings32 { out.wide_strings32.as_slice() } else { &[] };
    //    (kuna `kernlog`) A kernel module's level-prefixed literals go before the
    //    1-byte facts, whose run starts one byte inside each; the addresses are
    //    parked for the printer, which spells the prefix as its macro.
    let kernlog =
        if prog.arch().analysis_kernlog { out.kernlog_strings.as_slice() } else { &[] };
    if !kernlog.is_empty() {
        let mut literals: Vec<u64> = kernlog.iter().map(|fact| fact.addr).collect();
        literals.sort_unstable();
        literals.dedup();
        prog.arch_mut().kernlog_literals = Rc::new(literals);
    }
    //    The shared `len / char_size` element count stays exact for both: a
    //    terminated fact's len includes its NUL slot, a bounded fact's len IS
    //    the element count (char_size 1, no terminator byte to add).
    for (fact, char_size) in out
        .bounded_strings
        .iter()
        .map(|f| (f, 1u32))
        .chain(wide32.iter().map(|f| (f, 4u32)))
        .chain(wide.iter().map(|f| (f, 2u32)))
        .chain(kernlog.iter().map(|f| (f, 1u32)))
        .chain(out.strings.iter().map(|f| (f, 1u32)))
    {
        if blob_extents.contains(fact.addr) {
            continue;
        }
        let addr = Address::new(Rc::clone(code_space), fact.addr);
        // Conservative guard: skip an address that already carries a symbol (an
        // existing data/function symbol must not be shadowed). Ghidra likewise
        // only lays string data where the listing is undefined.
        let occupied = {
            let arch = prog.arch();
            match arch.symboltab.get_global_scope() {
                Some(global) => {
                    arch.symboltab.find_function(global, &addr).is_some()
                        || arch.is_lazy_entry(addr.get_offset())
                        || arch
                            .symboltab
                            .find_container(global, &addr, 1, &Address::new_invalid())
                            .is_some()
                }
                None => false,
            }
        };
        if occupied {
            continue;
        }

        // char[len]: getTypeChar(getSizeOfChar()) -> getTypeArray(len, char). Both
        // are fallible TypeFactory queries (the type group must be built by now).
        // `fact.len` is the BYTE span including the terminator, so the array's
        // element count is `len / char_size` — identical for the 1-byte width.
        let ch = if char_size == 1 {
            prog.arch().types().get_type_char(prog.arch().types().get_size_of_char())?
        } else {
            // A language whose <coretypes> declares no 2- or 4-byte character type
            // has no `wchar2`/`wchar4` to plant. Skip the wide fact rather than fail
            // the whole commit — the 1-byte arm keeps its original hard failure.
            match prog.arch().types().get_type_char(char_size as int4) {
                Ok(ch) => ch,
                Err(_) => continue,
            }
        };
        let arr = prog
            .arch()
            .types()
            .get_type_array((fact.len / char_size) as i32, ch)?;

        // A cosmetic synthetic name `s_<addr>` (the symbol exists to carry the
        // char[N] type at the address; the printer renders the literal, not the
        // name). Placed in its namespace-resolved scope (global here).
        let name = format!("s_{:x}", fact.addr);
        let arch = prog.arch_mut();
        let (scope, base) =
            arch.symboltab.find_create_scope_from_symbol_name(&name, "::", None, num_spaces)?;
        let (sid, _) =
            arch.symboltab.add_symbol_mapped(scope, &base, arr, &addr, &Address::new_invalid())?;
        arch.symboltab.set_attribute(sid, kuna_decomp::varnode::varnode_flags::typelock);
    }

    // 4a'. (kuna `cfstrings`) Mach-O Core Foundation constant strings. Each
    //     `__cfstring` entry is typed a typelocked opaque `struct __CFString`
    //     symbol, whose pointer the factory spells `CFStringRef`, so a reference
    //     to the entry is a `CFStringRef`; AND the StringManager is seeded at the
    //     entry address with the string its char pointer resolved to, so the
    //     printer renders the literal (`CFSTR("launch-report")`) instead of
    //     `dat_<addr>`, across the CFString struct indirection it cannot follow
    //     on its own. The type spans the entry, never the string: a string-sized
    //     type would overrun the next entry and hide it behind this one's symbol.
    //     The seed goes in before the symbol, at char width 1, the width the
    //     printer reads an entry's string with. The entry ranges were marked
    //     read-only by the pass (arm 1b), which the route requires. A data
    //     symbol already on an entry keeps its name, but the entry is still
    //     seeded, and a symbol inside the entry, mapped before the paint, takes
    //     the read-only flag. Empty under `--option cfstrings off`.
    let cfstring_record = match out.cfstrings.first() {
        Some(fact) => kuna_decomp::kuna_cfstr::declare_types(
            prog.arch().types(),
            fact.size as i32,
            code_space.get_word_size(),
        )?,
        None => None,
    };
    for fact in &out.cfstrings {
        let addr = Address::new(Rc::clone(code_space), fact.addr);
        let (function, holder) = {
            let arch = prog.arch();
            match arch.symboltab.get_global_scope() {
                Some(global) => (
                    arch.symboltab.find_function(global, &addr).is_some() || arch.is_lazy_entry(addr.get_offset()),
                    arch.symboltab.find_container(global, &addr, 1, &Address::new_invalid()).map(|e| {
                        let entry = arch.symboltab.entry(global, e);
                        let start = entry.addr.get_offset();
                        let end = start.saturating_add(u64::try_from(entry.size).unwrap_or(u64::MAX));
                        let inside = start >= fact.addr && end <= fact.addr.saturating_add(u64::from(fact.size));
                        (entry.symbol, inside)
                    }),
                ),
                None => (false, None),
            }
        };
        if function {
            continue;
        }
        prog.arch().string_manager.borrow_mut().base.register_string_at(&addr, &fact.bytes, 1);
        let arch = prog.arch_mut();
        arch.cfstring_entries.insert(fact.addr);
        if let Some((sid, inside)) = holder {
            if inside {
                arch.symboltab.set_attribute(sid, kuna_decomp::varnode::varnode_flags::readonly);
            }
            continue;
        }
        let ty = match &cfstring_record {
            Some(record) if record.get_size() == fact.size as i32 => Rc::clone(record),
            _ => {
                let ch = prog.arch().types().get_type_char(prog.arch().types().get_size_of_char())?;
                prog.arch().types().get_type_array(fact.size as i32, ch)?
            }
        };
        let name = format!("s_{:x}", fact.addr);
        let arch = prog.arch_mut();
        let (scope, base) =
            arch.symboltab.find_create_scope_from_symbol_name(&name, "::", None, num_spaces)?;
        let (sid, _) =
            arch.symboltab.add_symbol_mapped(scope, &base, ty, &addr, &Address::new_invalid())?;
        arch.symboltab.set_attribute(sid, kuna_decomp::varnode::varnode_flags::typelock);
    }

    // 4b. (kuna `libctypes`) Data symbols the analysis tier types outright — the
    //     stdio stream slots. Installed `typelock|namelock`: the name so the slot
    //     renders `stdout` rather than `dat_c088`, the TYPE because a dynamic
    //     relocation binding `stdout` is a declaration that the word holds a
    //     `FILE *`, not a guess type propagation may improve on. Without the
    //     typelock the two renderings of one global disagree inside a single
    //     binary — a function that also calls `__overflow(FILE *, int)` infers the
    //     stream, and one that only hands `stdout` to the image's own helper does
    //     not.
    //
    //     Placed BETWEEN the string literals (arm 4) and the loader data stream
    //     (arm 4a), so the two richer sources above still win every address they
    //     claim, and the loader's own untyped `undefined8` naming of the same slot
    //     is skipped by its `occupied` guard below. The stream is empty unless the
    //     `libctypes` gate is on (`LibcTypesPass` returns before it collects).
    let stream_syms = out.typed_data.as_slice();
    for fact in stream_syms {
        let addr = Address::new(Rc::clone(code_space), fact.addr);
        // A function symbol on an import slot only carries the import's name; the
        // slot is still a pointer word whose type the stream declares.
        let import_slot = prog.is_import_slot(fact.addr);
        let occupied = {
            let arch = prog.arch();
            match arch.symboltab.get_global_scope() {
                Some(global) => {
                    let names_import = |s: &kuna_decomp::database::Symbol| {
                        import_slot
                            && matches!(s.kind, kuna_decomp::database::SymbolKind::Function { .. })
                    };
                    (arch.symboltab.find_function(global, &addr).is_some() && !import_slot)
                        || arch.is_lazy_entry(addr.get_offset())
                        || arch
                            .symboltab
                            .find_container_matching(global, &addr, 1, &Address::new_invalid(), |s| {
                                !names_import(s)
                            })
                            .is_some()
                }
                None => false,
            }
        };
        if occupied {
            continue;
        }
        let name = data_names.name(&fact.name, fact.addr);
        let arch = prog.arch_mut();
        let (scope, base) = arch.symboltab.find_create_scope_from_symbol_name(
            &name,
            "::",
            None,
            num_spaces,
        )?;
        // An untyped label the load already placed under that name at that
        // address (an `itaniumrtti` vptr) takes the type instead of a second
        // symbol beside it.
        let labelled = arch.symboltab.find_by_name(scope, &base).into_iter().find(|&sid| {
            let sym = arch.symboltab.symbol(sid);
            matches!(sym.kind, kuna_decomp::database::SymbolKind::Plain)
                && (sym.flags & kuna_decomp::varnode::varnode_flags::typelock) == 0
                && sym.mapentry.first().is_some_and(|&e| arch.symboltab.entry(sym.scope, e).get_addr() == &addr)
        });
        let sid = match labelled {
            Some(sid) => {
                arch.symboltab.retype_symbol(sid, Rc::clone(&fact.type_))?;
                sid
            }
            None => {
                arch.symboltab
                    .add_symbol_mapped(scope, &base, Rc::clone(&fact.type_), &addr, &Address::new_invalid())?
                    .0
            }
        };
        arch.symboltab.set_attribute(
            sid,
            kuna_decomp::varnode::varnode_flags::typelock
                | kuna_decomp::varnode::varnode_flags::namelock,
        );
    }

    // 4a. Loader data symbols: the defined `STT_OBJECT` entries of `.symtab` /
    //     `.dynsym` (`ConsoleProgram::loader_data_objects`). Installed exactly like
    //     the DWARF data globals of arm 1a — an `undefined<size>` global with
    //     `namelock` only, so the container query matches at the real access width
    //     and type propagation still infers the object's real type — but committed
    //     HERE, last, so the two richer sources win every address they claim: a
    //     DWARF-described global keeps its DWARF extent (arm 1a) and a detected
    //     string literal keeps its `char[N]` typelock (arm 4). What is left is the
    //     set neither reaches, and that is precisely the interesting one: a
    //     copy-relocated libc extern (`optind`, `stdin`, `stdout`, `optarg`) has a
    //     `.bss` address and a `.dynsym` entry but no `.debug_info` DIE, so before
    //     this arm it rendered `dat_20a098`. IDA Pro and Ghidra both name data
    //     objects from the symbol table independently of debug info.
    //     The stream is collected at `load file` but committed HERE at `read
    //     symbols`; the stash is drained so a second `read symbols` does not
    //     re-commit.
    let loader_data_objects = std::mem::take(&mut prog.loader_data_objects);
    for (sym_addr, name, size) in &loader_data_objects {
        let addr = Address::new(Rc::clone(code_space), *sym_addr);
        let occupied = {
            let arch = prog.arch();
            match arch.symboltab.get_global_scope() {
                Some(global) => {
                    arch.symboltab.find_function(global, &addr).is_some()
                        || arch.is_lazy_entry(addr.get_offset())
                        || arch
                            .symboltab
                            .find_container(global, &addr, 1, &Address::new_invalid())
                            .is_some()
                }
                None => false,
            }
        };
        if occupied {
            continue;
        }
        // `size` is a raw ELF/PE/Mach-O `st_size`: a `u64` read straight out of
        // attacker-controlled bytes that no header check validates. Clamp it into
        // the type factory's `int4` domain BEFORE the cast. Clamping after the cast
        // (`.max(1) as int4`) truncates first, so `0x1_0000_0000` became a size-0
        // type that `add_symbol_internal` rejects — aborting the WHOLE analysis
        // commit for the binary, not one symbol — and `0xffff_fff0` became a
        // NEGATIVE size that indexed the type factory's cache out of bounds and
        // took the process down. A declared extent is never trusted to be
        // representable. GH-339.
        let ct = prog
            .arch()
            .types()
            .get_base(
                (*size).clamp(1, int4::MAX as u64) as int4,
                kuna_decomp::dtype::type_metatype::TYPE_UNKNOWN,
            )?;
        let name = data_names.name(name, *sym_addr);
        let arch = prog.arch_mut();
        let (scope, base) =
            arch.symboltab.find_create_scope_from_symbol_name(&name, "::", None, num_spaces)?;
        let (sid, _) =
            arch.symboltab.add_symbol_mapped(scope, &base, ct, &addr, &Address::new_invalid())?;
        arch.symboltab.set_attribute(sid, kuna_decomp::varnode::varnode_flags::namelock);
    }

    // 4c. (kuna `blobs`) Embedded images and archives, last so every named or
    //     typed claim on the address is kept.
    crate::kuna_blobdata::commit(prog, code_space, &out.blobs, &mut data_names, num_spaces)?;

    // 4b. The C runtime declaration `elfmain` or `machomain` has for an
    //     executable's own `main`. Not parked on the symbol: the drive locks only its `int`
    //     return and names and types the parameters `main`'s own analysis
    //     recovers (`kuna_decomp::kuna_elfmaindecl`). Any prototype another
    //     stream parks on `main` (DWARF) wins outright.
    for (addr, pieces) in out.main_decl_at {
        prog.arch_mut().elfmain_main_decl = Some((Address::new(Rc::clone(code_space), addr), pieces));
    }

    // 5. Library prototypes (the kuna analog of ApplyDataArchiveAnalyzer): park each
    //    on its named global callee. `ActionDefaultParams` later copies the callee's
    //    prototype into the caller's call spec, so the argument constants get typed
    //    (e.g. `puts(char*)` types `0x400915` as a char pointer, which — with the
    //    read-only markup applied above and the StringManager — renders the string
    //    literal `puts("Username: ")`). A name with no matching FunctionSymbol is a
    //    silent no-op.
    //    (kuna `objcivars`) An Objective-C method whose class has an instance
    //    struct takes `self` as `Class *` instead of the encoding's `id`.
    let self_types: std::collections::HashMap<String, Rc<kuna_decomp::dtype::Datatype>> =
        if prog.arch().analysis_objcivars { out.objc_self_types.into_iter().collect() } else { Default::default() };
    for mut pieces in out.prototypes {
        if let Some(st) = self_types.get(&pieces.name) {
            if let Some(first) = pieces.intypes.first_mut() {
                *first = Rc::clone(st);
            }
        }
        let name = pieces.name.clone();
        prog.arch_mut().set_function_prototype_pieces(&name, pieces);
    }

    // 5c. Library prototypes bound by ENTRY ADDRESS. Same
    //     store as 5, different key, and the key is the whole point: a PE import
    //     is registered TWICE (the size-0 IAT slot the engine constant-folds
    //     through and the `FF 25` thunk veneer a direct `call` targets), the
    //     global by-name query of step 5 answers with the slot, and
    //     `ActionDefaultParams` reads `callee_proto_pieces(entry)` at whichever
    //     one the call actually resolves to. Applied after 5 so an address-keyed
    //     signature wins over a by-name one for the same function, and before the
    //     C++ streams below so DWARF ground truth still wins over both.
    let mut dwarf_prototypes = out.cpp_dwarf.prototypes;
    for (addr, pieces) in out.prototypes_at {
        // A verified import declaration carries the return type that an
        // Itanium function name usually omits. Apply it with DWARF in 5a.
        if pieces.void_prototype_source == Some(kuna_decomp::fspec::VoidPrototypeSource::Declaration) {
            dwarf_prototypes.push((addr, pieces));
            continue;
        }
        let a = Address::new(Rc::clone(code_space), addr);
        // A stub bound to a function the image defines reaches no import, and the
        // name of an import of no known library is not the table's.
        let stated = declares_import(&pieces)
            && !prog.is_unproven_import(addr)
            && kuna_decomp::kuna_pltlocal::target_of(&prog.arch().plt_local, addr).is_none();
        prog.arch_mut().set_function_prototype_pieces_at(&a, pieces);
        if stated {
            prog.arch_mut().symboltab.state_prototype_source(&a, PrototypeSource::LibraryTable);
        }
    }
    let held: Vec<_> = out
        .arm_float_prototypes
        .into_iter()
        .map(|(at, pieces)| (at.map(|a| Address::new(Rc::clone(code_space), a)), pieces))
        .collect();
    prog.arch_mut().arm_float_library_prototypes.extend(held);

    // 5d. A C runtime import is `__cdecl` even where the image's default
    //     convention leaves the cleanup to each callee (`x86win.cspec`'s
    //     `__stdcall`), so its signature must not be read as bytes it pops.
    //     An x87 math intrinsic (`_CIsin`) keeps the x87 model bound in 7a.
    if let Some(cdecl) = c_runtime_model(prog.arch()) {
        for name in &out.c_runtime_imports {
            if kuna_decomp::kuna_x87intrinsic::is_intrinsic(name) {
                continue;
            }
            prog.arch_mut().set_function_prototype_model(name, Rc::clone(&cdecl));
        }
    }

    // 5b. (kuna `cppsig`) The DEMANGLED prototypes, bound by entry address like
    //     the DWARF ones below. Applied BEFORE them on purpose: a mangled symbol
    //     carries a DECLARATION (which can disagree with the code a compiler
    //     actually emitted), DWARF carries ground truth, so wherever both reach a
    //     function the DWARF signature must be the one that survives. Empty when
    //     `--option cppsig off`. An MSVC declaration laid out for a named
    //     convention is parked with that model, and dropped where the spec does
    //     not register it as a model of its own (only an alias of the default),
    //     since its storage would then be the default's. It is also locked onto
    //     the symbol, as a `prototype` directive is, because a call through a PE
    //     import slot reads the symbol's prototype, not the parked pieces; and
    //     the address is recorded so the flow can make such a call direct.
    //     (kuna `msvcbyval`) An MSVC import applied open at a by-value class also
    //     parks its whole declaration for the call sites to size, and the entries
    //     that build an object at an address they are handed (a constructor, or an
    //     applied declaration returning a class by value) are recorded.
    let mut msvc_applied: std::collections::BTreeSet<u64> = std::collections::BTreeSet::new();
    for sig in cppsig_protos {
        let kuna_analysis::demangle::kuna_cppsig::SelectedSig { addr, pieces, model, msvc } = sig;
        let a = Address::new(Rc::clone(code_space), addr);
        let model = match model {
            Some(name) => {
                let model = prog.arch().get_model(name).filter(|m| m.get_alias_parent().is_none()).cloned();
                let Some(model) = model else { continue };
                prog.arch_mut().set_function_prototype_model_at(&a, Rc::clone(&model));
                Some(model)
            }
            None => None,
        };
        if msvc {
            let target = crate::assertions::ProtoTarget::At(a.clone(), String::new());
            crate::assertions::lock_prototype_on_symbol(prog, &target, &pieces, model.as_ref());
            if let Some(space) = a.get_space() {
                prog.arch_mut().msvcsig_import_slots.insert((space.get_index(), addr));
            }
            msvc_applied.insert(addr);
        }
        prog.arch_mut().set_function_prototype_pieces_at(&a, pieces);
    }
    let space_index = code_space.get_index();
    for (addr, decl) in msvc_byval {
        if msvc_applied.contains(&addr) {
            Rc::make_mut(&mut prog.arch_mut().msvc_byval_decls).insert((space_index, addr), decl);
        }
    }
    for (addr, kind) in msvc_builders {
        let applied = kind == kuna_decomp::kuna_msvcbyval::Builder::This || msvc_applied.contains(&addr);
        if applied {
            Rc::make_mut(&mut prog.arch_mut().msvc_builders).insert((space_index, addr), kind);
        }
    }

    // 5a. (kuna `cppproto`) The DWARF prototypes bound by ENTRY ADDRESS. Applied
    //     AFTER the by-name pass so the address-resolved signature wins wherever
    //     both reach the same function — address is the key the read side already
    //     uses, and the only one that survives C++ (a demangled template name is
    //     normalized to `maxof`; a qualified name lives in a nested scope the
    //     global by-name query never reaches). Empty when the gate is off.
    park_dwarf_prototypes(prog, code_space, dwarf_prototypes);
    for fact in go_prototypes {
        let a = Address::new(Rc::clone(code_space), fact.entry);
        if let Some(site) = fact.status_site {
            prog.arch_mut().go_chanrecv_status_sites.insert(fact.entry, site);
        }
        prog.arch_mut().set_go_dwarf_prototype_at(&a, fact.pieces, fact.string_input);
        if fact.as_declared {
            prog.arch_mut().symboltab.state_prototype_source(&a, PrototypeSource::DebugInfo);
        }
        if let Some(receiver) = fact.pointer_receiver {
            prog.arch_mut().symboltab.attach_go_pointer_receiver(&a, receiver);
        }
    }

    // 6. Processor-context decode-mode paints (the kuna analog of ARM's
    //    `ARM_ElfExtension`/`ArmSymbolAnalyzer` `programContext.setValue(TMode,…)`).
    //    Paint each over the engine's ContextDatabase BEFORE any instruction is
    //    decoded (we are still inside bootstrap_from_object, before any `load
    //    function` decode — the timing the ARM Thumb mode requires). `end: None`
    //    is the single-address point set (paint-to-next-change-point, Ghidra's
    //    per-symbol `setValue(v,a,a,val)` shape); `Some(end)` paints the explicit
    //    `[addr, end)` range (the `$t`-run form).
    //
    //    CRITICAL gate-safety: `set_variable`/`set_variable_region` return Err when
    //    the named context variable is NOT registered by the active language (e.g.
    //    `TMode` on x86-64). That MUST be a SILENT no-op — otherwise every non-ARM
    //    ELF decompile would regress. The producing pass already gates on the
    //    object being ARM (so on a non-ARM binary `out.context_paints` is empty),
    //    and this swallow is the belt-and-suspenders second guard.
    prog.arch_mut().arm_inventory_modes = out.inventory_context_paints.iter()
        .filter_map(|paint| Some((paint.addr, paint.end?, paint.value))).collect();
    for paint in &out.context_paints {
        let begin = Address::new(Rc::clone(code_space), paint.addr);
        // Drop the Result: an unregistered context variable (non-ARM language) is
        // a faithful no-op, mirroring ArmSymbolAnalyzer.canAnalyze == false.
        let _ = prog.arch().with_context_db_mut(|db| match paint.end {
            Some(end) => {
                let endad = Address::new(Rc::clone(code_space), end);
                db.set_variable_region(paint.var.as_bytes(), &begin, &endad, paint.value)
            }
            None => db.set_variable(paint.var.as_bytes(), &begin, paint.value),
        });
    }

    // 7. Tracked register VALUES (the kuna analog of MipsAddressAnalyzer's
    //    per-function register-value seeding / the console `set track <reg> <val>
    //    <start> <end>`). For each fact, resolve the register varnode and seed the
    //    constant, truncated to the register's width, over `[func_addr,
    //    func_addr+1)` via `create_set` — the exact `IfcSettrackedrange` recipe (ifacedecomp.rs IfcSettrackedrange). The
    //    per-function `build_arch_handle` then snapshots the track base into the
    //    per-function ArchContext (`tracked_sets = clone_trackbase()`), and `ActionConstbase` (S3)
    //    emits `COPY #val -> reg` at the entry block, which constant propagation
    //    consumes (so a MIPS PIC `$gp`-relative load resolves). Committed here, at
    //    `read symbols`, BEFORE any `load function` decode — the correct timing.
    //
    //    CRITICAL gate-safety (same shape as the context paints above):
    //    `get_register_varnode` returns Err when the named register is NOT defined
    //    by the active language (e.g. `t9` on x86-64). That MUST be a SILENT no-op —
    //    otherwise a non-MIPS decompile would regress. The producing pass already
    //    gates on the object being MIPS (so on a non-MIPS binary `out.tracked_regs`
    //    is empty), and this swallow is the belt-and-suspenders second guard.
    for fact in &out.tracked_regs {
        let Ok(loc) = prog.arch().get_register_varnode(fact.reg.as_bytes()) else {
            // Register not defined by this language (non-MIPS): faithful no-op.
            continue;
        };
        let begin = Address::new(Rc::clone(code_space), fact.func_addr);
        // `[func_addr, func_addr+1)` — the per-function point range Ghidra uses
        // (setRegisterValue(funcAddr, funcAddr, …)); +1 makes the [addr1, addr2)
        // create_set range non-empty (addr2 > addr1, as IfcSettrackedrange requires).
        let end = Address::new(Rc::clone(code_space), fact.func_addr.wrapping_add(1));
        let val = fact.value & kuna_base::address::calc_mask(loc.size as i32);
        prog.arch().with_context_db_mut(|db| {
            // C++ createSet(addr1,addr2); track = def (copy default as base); push —
            // the exact IfcSettrackedrange body for a ranged `set track`.
            let def = db.get_tracked_default().clone();
            let track = db.create_set(&begin, &end);
            *track = def;
            track.push(kuna_sleigh::globalcontext::TrackedContext { loc, val });
        });
    }
    for fact in &out.entry_tracks {
        let Ok(loc) = prog.arch().get_register_varnode(fact.reg.as_bytes()) else {
            continue;
        };
        let val = fact.value & kuna_base::address::calc_mask(loc.size as i32);
        let begin = Address::new(Rc::clone(code_space), fact.func_addr);
        let track = prog.arch_mut().loader_entry_tracks.entry(begin).or_default();
        if !track.iter().any(|seed| seed.loc == loc) {
            track.push(kuna_sleigh::globalcontext::TrackedContext { loc, val });
        }
    }

    // 7a. A function bound to a named prototype model without a signature: its
    //     parameters, and those of every direct call to it, are recovered under
    //     that model.
    commit_model_facts(prog, code_space, &out.models);

    // 7b. (kuna `swifttypes`) Register-pinned parameters: each resolved through
    //     the language's register table and parked on the function's entry in
    //     the shape of a console `map param`, which the decompile drive seeds
    //     the function's own decompile with. A register the language does not
    //     define is a silent no-op, as for the tracked registers above.
    if prog.arch().analysis_swifttypes {
        for fact in &out.swift_types.param_locks {
            let Ok(loc) = prog.arch().get_register_varnode(fact.reg.as_bytes()) else {
                continue;
            };
            let Some(space) = loc.space.clone() else { continue };
            let piece = kuna_decomp::fspec::ParameterPieces {
                addr: Address::new(space, loc.offset),
                type_: Some(Rc::clone(&fact.type_)),
                flags: kuna_decomp::fspec::parameter_pieces_flags::TYPELOCK
                    | kuna_decomp::fspec::parameter_pieces_flags::NAMELOCK,
            };
            let entry = Address::new(Rc::clone(code_space), fact.func_addr);
            let locks = prog.arch_mut().loader_param_locks.entry(entry).or_default();
            locks.retain(|(i, _, _)| *i != fact.index);
            locks.push((fact.index, fact.name.clone(), piece));
        }
        // (kuna `swiftcall`) Model-only bindings and the unlocked `self`
        // hints, the register again resolved through the language.
        commit_model_facts(prog, code_space, &out.swift_types.models);
        commit_input_hints(prog, code_space, &out.swift_types.input_hints);
        let throws = prog.arch().get_model(kuna_decomp::kuna_swiftcall::SWIFTCALL_THROWS).cloned();
        let reg = |name: &str| {
            let loc = prog.arch().get_register_varnode(name.as_bytes()).ok()?;
            Some((Address::new(loc.space.clone()?, loc.offset), loc.size as i32))
        };
        let call = prog.arch().get_model(kuna_decomp::kuna_swiftcall::SWIFTCALL).cloned();
        if let (Some((self_reg, error_reg)), Some(call), Some(throws)) = (out.swift_types.regs, call, throws) {
            if let (Some(self_reg), Some(error_reg)) = (reg(self_reg), reg(error_reg)) {
                let maybe_self = out
                    .swift_types
                    .models
                    .iter()
                    .filter(|f| f.maybe_self)
                    .map(|f| (code_space.get_index(), f.func_addr))
                    .collect();
                let no_self = out.swift_types.no_self.iter().map(|&f| (code_space.get_index(), f)).collect();
                prog.arch_mut().loader_swift_abi = Some(Rc::new(kuna_decomp::kuna_swiftcall::SwiftAbi {
                    self_reg,
                    error_reg,
                    call,
                    throws,
                    maybe_self,
                    no_self,
                }));
            }
        }
    }

    // 7c. An Objective-C direct method's `self`, the same unlocked hint; a
    //     function Swift already hinted keeps that one.
    commit_input_hints(prog, code_space, &out.objc_self_hints);
    commit_input_hints(prog, code_space, &out.itanium_this_hints);
    if let Some(vftables) = &out.vftables {
        prog.arch_mut().loader_vftables = Some(Rc::clone(vftables));
    }

    // 7d. (kuna `swiftmetadata`) Each local Swift enum's case count by its
    //     metadata accessor: the bound of the table its `switch` indexes
    //     (`p2_lift/kuna_switchextent.rs`).
    prog.arch_mut().loader_swift_enum_cases =
        Rc::new(out.swift_enum_cases.iter().copied().collect());

    // 8. Call-fixups (the kuna analog of CallFixupAnalyzer's install loop): for
    //    each function the pass matched to a cspec call-fixup `<target>`, tag it
    //    with that fixup's inject id so the engine replaces the CALL with the fixup
    //    body (e.g. the `-pg` `mcount`/`__fentry__` profiling call dissolves). This
    //    is precisely the `IfcFixupApply` body (resolve fixup name → inject id;
    //    resolve function name → sid; set_function_inject_id), driven by the
    //    analyzer instead of by hand — and guarded by Ghidra's `getCallFixup()==null`
    //    check (`CallFixupAnalyzer.java:89`): only set when no fixup is already
    //    parked, so a hand-applied `fixup apply` is never clobbered. A name with no
    //    registered fixup or no matching FunctionSymbol is a silent no-op.
    if !out.call_fixups.is_empty() {
        for fact in &out.call_fixups {
            let Ok(sid) = prog.arch().query_global_function(&fact.func_name) else {
                continue;
            };
            install_named_call_fixup(prog.arch_mut(), sid, &fact.func_name);
        }
    }

    // 8. DWARF stack LOCALS (the kuna analog of `DWARFFunctionImporter`'s
    //    `commitLocal` loop — DWARF subtask 3): park each named, typed
    //    `DW_OP_fbreg` local on its owning function (by entry VMA). Unlike the
    //    other arms, a local is NOT installed into a persistent symbol table here:
    //    a function's `ScopeLocal` is built fresh per-decompile (it is owned by the
    //    transient `Funcdata`, not the global symboltab). So these are stashed and
    //    re-seeded into the rebuilt `Funcdata`'s stack scope at decompile time by
    //    `IfcDecompile` (via `dwarf_locals_for` -> the `map addr`/`seed_mapped_symbols`
    //    path) — exactly how the console carries a hand-typed `map addr` stack
    //    symbol across the IR rebuild. `stack_offset` is already in stack-space
    //    coordinates (the frame base plus `fbreg`); the Address is built lazily at
    //    lookup so it binds the live stack space.
    for fact in out.locals {
        prog.dwarf_locals.entry(fact.func_addr).or_default()
            .push((fact.name, fact.type_, fact.stack_offset));
    }

    // 9. Source-line comments from the DWARF and CVF trace analyzers.
    //    Each `.debug_line` row's `file:line` is installed into the architecture's
    //    `commentdb` as a `Comment::user2` (the instruction-comment type the C
    //    printer emits as a `/* … */` line at the op's address). The printer reads
    //    `arch.commentdb` at `print C` time and `CommentSorter` places each comment
    //    in the basic block holding its instruction. `func_addr`/`addr` build their
    //    Address in the code space; a duplicate (same fad,ad,text) is dropped by
    //    `extend_unique` (the script also de-dups via `appendComment`).
    //    Produced by opt-in source-line passes; empty otherwise, so
    //    the default output is byte-identical to before this arm.
    if !out.comments.is_empty() {
        let comments = out.comments.into_iter().map(|fact| kuna_decomp::architecture::ArchWarning {
            tp: kuna_decomp::comment::comment_type::USER2,
            func_addr: Address::new(Rc::clone(code_space), fact.func_addr),
            addr: Address::new(Rc::clone(code_space), fact.addr),
            text: fact.text,
        });
        prog.arch_mut().commentdb.extend_unique(comments.collect());
    }

    // 9a. (kuna `entrymainproto`) The declarations of a PE's `main` and `WinMain`,
    //     on whatever function carries the name now. A prototype any stream above
    //     parked there (DWARF, a decorated name) is kept.
    crate::kuna_userentries::commit(prog, code_space, out.user_entries);

    // 10. (kuna `thunknames`) A renamed jump thunk takes its target's prototype,
    //     after every prototype stream above has parked its own.
    kuna_thunknames::inherit_prototypes(prog, code_space, &jump_thunks, &renamed_thunks);

    Ok(())
}

/// Bootstrap from a parsed XML document root (a `<binaryimage>` or a
/// `<decompilertest>` wrapping one), reading the arch id off the
/// `<binaryimage>` element.  Used by `load file` (path → parse → bootstrap).
pub fn bootstrap_from_root(root: &Rc<Element>, spec_roots: &[String]) -> KunaResult<ConsoleProgram> {
    Bootstrap::new(spec_roots).xml_root(root)
}

/// The arch id and `<binaryimage>` a parsed XML document root names.
pub(crate) fn xml_root_image(root: &Rc<Element>) -> KunaResult<(Rc<Element>, String)> {
    let binaryimage = find_binaryimage(root)
        .ok_or_else(|| KunaError::lowlevel("Could not find binaryimage tag"))?;
    let arch_id = attr(&binaryimage, "arch")
        .ok_or_else(|| KunaError::lowlevel("<binaryimage> has no arch attribute"))?;
    Ok((binaryimage, arch_id))
}

/// The ELF magic (`\x7fELF`), used to route `load file` to the object path.
const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
// Mach-O magics (design §1.4). On-disk byte orders of `MH_MAGIC*`/`FAT_MAGIC`.
const MACHO_LE64: [u8; 4] = [0xcf, 0xfa, 0xed, 0xfe]; // 0xfeedfacf, little-endian
const MACHO_LE32: [u8; 4] = [0xce, 0xfa, 0xed, 0xfe]; // 0xfeedface, little-endian
const MACHO_BE64: [u8; 4] = [0xfe, 0xed, 0xfa, 0xcf]; // 0xfeedfacf, big-endian
const MACHO_BE32: [u8; 4] = [0xfe, 0xed, 0xfa, 0xce]; // 0xfeedface, big-endian
const MACHO_FAT: [u8; 4] = [0xca, 0xfe, 0xba, 0xbe]; // FAT_MAGIC (big-endian on disk)

/// The COFF `IMAGE_FILE_MACHINE_*` values that begin a bare COFF object — the
/// leading little-endian `u16` of a relocatable `.obj`/`.o` (no `MZ`/`PE` header).
/// Limited to the machines kuna ships a `.sla` for (mirrors the design's
/// "COFF machine-type prefix" set); an unknown machine simply isn't claimed as a
/// COFF object and falls through to the XML branch (or `object`'s own reject).

/// Does `bytes` look like an object-format binary the [`ObjectLoadImage`] loader
/// can drive (design §1.4)? This admits **all** the supported object formats
/// unconditionally — ELF, Mach-O (`0xfeedfac*` / fat `0xcafebabe`), PE (`MZ` DOS
/// stub — the typed parser validates the PE header downstream), and a bare COFF
/// object (a leading `IMAGE_FILE_MACHINE_*` `u16`). Anything else routes to the
/// XML branch. (Multi-format support was promoted from the former
/// `--experimental-formats` flag to the default in increment 46; the XML/datatest
/// corpus never carries a PE/Mach-O/COFF magic, so its dispatch is unchanged.)
fn is_object_binary(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    let m: [u8; 4] = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if m == ELF_MAGIC {
        return true; // ELF — always admitted (the established path).
    }
    // Mach-O thin (any of the four byte orders) or fat/universal.
    if matches!(m, MACHO_LE64 | MACHO_LE32 | MACHO_BE64 | MACHO_BE32 | MACHO_FAT) {
        return true;
    }
    // PE: the `MZ` DOS stub. `object`'s typed PE parser validates the `PE\0\0`
    // header at the e_lfanew offset; a bare `MZ` that isn't a real PE will be
    // rejected there with a clean error (not silently mis-loaded).
    if &bytes[..2] == b"MZ" || kuna_analysis::loader::pe_dosmagic::is_pe_with_corrupt_dos_magic(bytes) {
        return true;
    }
    // Bare COFF object: a leading little-endian `IMAGE_FILE_MACHINE_*` machine
    // type (no DOS stub). Restricted to known machines so a coincidental 2-byte
    // prefix on XML/other input doesn't get mis-claimed.
    let machine = u16::from_le_bytes([bytes[0], bytes[1]]);
    PE_MACHINES.contains(&machine)
}

/// Reduce a Mach-O fat / universal binary to one arch slice's bytes — the single,
/// canonical slice-selection point at dispatch (design §3.4 / §8 PR-8). For a
/// thin (non-fat) input the `bytes` are returned **verbatim** (an exact, zero-copy
/// move), so the ELF / thin-Mach-O / PE / COFF paths are byte-identical.
///
/// The slice preference is, in order: an explicit `--slice <arch>` (the
/// `KUNA_MACHO_SLICE` env var the CLI exports), then the `--target` token's
/// leading arch stem (so the existing language-override flag also steers the
/// slice), else the deterministic default (x86-64 → arm64 → first arch present).
/// A fat header that cannot be peeled (unparsable, or no usable slice) is left
/// untouched, so the downstream `object::File::parse` produces the existing
/// "Unsupported file format" error rather than this silently mis-loading.
fn select_macho_slice(bytes: Vec<u8>, slice: Option<&str>, target: &str) -> Vec<u8> {
    use kuna_analysis::loader::macho_fat::{peel_fat_image, slice_pref};
    peel_fat_image(bytes, slice_pref(slice, Some(target)))
}

/// An IMG4 / IM4P / compressed kernelcache, admitted while `kernelcache` is not off.
fn is_apple_container(bytes: &[u8]) -> bool {
    kuna_decomp::kuna_kernelcache::KernelcacheChoice::in_force()
        != kuna_decomp::kuna_kernelcache::KernelcacheChoice::Off
        && kuna_analysis::loader::kuna_kernelcache::is_container(bytes)
}

const RAW_IMAGE_INPUT_HINT: &str =
    "unrecognized input format; for a headerless image use --raw-image --target <SLEIGH-language-id> --base <address> and at least one --entry/--addr <address>";

/// Bootstrap from a file path (the `decomp_dbg` `load file [<target>] <path>`
/// body). Detects the format by its leading bytes: `VZ` routes to the direct TE
/// loader, `:` identifies Intel HEX, an object-format magic ([`is_object_binary`]) routes to
/// [`ObjectLoadImage`], and a non-object is accepted as XML only when it parses
/// and contains the corpus's `<binaryimage>` element. Other bytes receive the
/// raw-image command guidance.
///
/// This mirrors the C++ `ArchitectureCapability::findCapability` dispatch: the
/// `xml` capability's `isFileMatch` claims a `<bi…` document, otherwise the BFD
/// path handles the real binary.  `target` is the optional `load file` target
/// token (the C++ BFD target / an explicit SLEIGH language id); it is honored on
/// the object path and ignored on the XML path (the XML carries its own `arch`).
///
/// [`is_object_binary`] admits ELF, PE, Mach-O and COFF; the XML / datatest
/// corpus never carries an object-format magic, so its dispatch routes to the XML
/// branch exactly as before.
pub fn bootstrap_from_file(
    path: &str,
    target: &str,
    spec_roots: &[String],
) -> KunaResult<ConsoleProgram> {
    Bootstrap::new(spec_roots).target(target).file(path)
}

/// What [`bootstrap_from_file`] found at a path, by its leading bytes.
pub(crate) enum FileInput {
    Carmel(Vec<u8>),
    IntelHex(Vec<u8>),
    Mz(Vec<u8>),
    Te(Vec<u8>),
    Object,
    Xml(Rc<Element>),
}

/// Read and classify the file [`bootstrap_from_file`] loads.
pub(crate) fn classify_file(path: &str) -> KunaResult<FileInput> {
    if kuna_analysis::loader::kuna_dyldcache::is_dyld_cache_file(Path::new(path))
        || kuna_analysis::image_bytes::ImageBytes::map_thin_macho(path).ok().flatten().is_some()
    {
        return Ok(FileInput::Object);
    }
    let bytes = std::fs::read(path)
        .map_err(|e| KunaError::lowlevel(format!("Unable to recognize imagefile {path}: {e}")))?;
    if kuna_analysis::loader::carmel_image::recognizes(&bytes) {
        return Ok(FileInput::Carmel(bytes));
    }
    if kuna_analysis::loader::ihex::recognizes(&bytes) {
        return Ok(FileInput::IntelHex(bytes));
    }
    if is_mz_dos_image(&bytes) {
        return Ok(FileInput::Mz(bytes));
    }
    if is_te_image(&bytes) {
        return Ok(FileInput::Te(bytes));
    }
    if bytes.starts_with(b"NSO0") || is_object_binary(&bytes) || is_apple_container(&bytes) {
        return Ok(FileInput::Object);
    }
    if !bytes
        .iter()
        .copied()
        .skip_while(u8::is_ascii_whitespace)
        .next()
        .is_some_and(|byte| byte == b'<')
    {
        return Err(KunaError::lowlevel(RAW_IMAGE_INPUT_HINT));
    }
    let mut store = DocumentStorage::new();
    let root = match store.parse_document(&bytes) {
        Ok(document) => document.get_root().clone(),
        Err(error) => {
            return Err(KunaError::lowlevel(format!("{error}; {RAW_IMAGE_INPUT_HINT}")));
        }
    };
    if find_binaryimage(&root).is_none() {
        return Err(KunaError::lowlevel(RAW_IMAGE_INPUT_HINT));
    }
    Ok(FileInput::Xml(root))
}

/// The ARM decode mode named by [`ARM_ISA_ENV`], for the entry points that
/// take none.
pub(crate) fn arm_isa_from_env() -> KunaResult<Option<ArmIsa>> {
    std::env::var(ARM_ISA_ENV)
        .ok()
        .map(|value| ArmIsa::parse(&value))
        .transpose()
        .map_err(KunaError::lowlevel)
        .map(Option::flatten)
}

/// Iterate the opened [`LoadImageXml`]'s symbol records (name → address) into a
/// [`ProgramSymbol`] list (the `readLoaderSymbols` hook).
fn read_loader_symbols(loader: Option<&LoadImageXml>) -> Vec<ProgramSymbol> {
    match loader {
        Some(l) => read_loader_symbols_generic(l, None),
        None => Vec::new(),
    }
}

/// `readLoaderSymbols` over any opened [`LoadImage`] (the ELF path reuses this
/// against the [`ObjectLoadImage`]; the symbol must already be attached to a
/// space so `getNextSymbol` can build the `Address`).
///
/// `records` are the loader's own records of the same symbols, in the order
/// `getNextSymbol` yields them ([`ObjectLoadImage::func_symbol_records`]),
/// which state each name's origin and binding; a symbol they do not match
/// states neither. Without them (an XML image), every name is the image's
/// symbol list's, as it spells it, with no binding.
fn read_loader_symbols_generic(
    loader: &dyn LoadImage,
    records: Option<&[kuna_analysis::loadimage_object::LoaderSymbol]>,
) -> Vec<ProgramSymbol> {
    let mut out = Vec::new();
    loader.open_symbols();
    loop {
        let mut record = LoadImageFunc::default();
        if !loader.get_next_symbol(&mut record) {
            break;
        }
        let name = String::from_utf8_lossy(&record.name).into_owned();
        // (kuna `symbolnamebound`) Bound the loader's own name list to the same
        // scope path the symbol table will nest it under, so ONE spelling
        // reaches every surface -- `functions`, the `// Function:` header, the
        // emitted declaration and the call site. A no-op (borrowed, unallocated)
        // for every real name.
        let bounded =
            kuna_decomp::kuna_symbolnamebound::bound_scope_path(&name, "::").into_owned();
        let (origin, binding) = match records {
            Some(records) => {
                let stated = records.get(out.len()).filter(|r| r.name == name && r.addr == record.address.get_offset());
                stated.map_or((None, None), |r| (Some(r.origin.clone()), r.binding.map(str::to_string)))
            }
            None => (Some(NameOrigin::new(NameSource::SymbolTable)), None),
        };
        out.push(ProgramSymbol {
            ordinal: 0,
            origin: origin.map(|origin| origin.rewritten(&name, &bounded)),
            name: bounded,
            addr: record.address,
            object_location: None,
            binding,
            provenance: EntryProvenance::Mapped,
        });
    }
    out
}

/// The `(part, parent)` entries of split function parts among the symbols of
/// an XML image, whose names are as written.
fn xml_split_parts(symbols: &[ProgramSymbol]) -> Vec<(u64, u64)> {
    symbols
        .iter()
        .filter_map(|part| {
            let parent = kuna_analysis::loadimage_object::split_part_parent(part.name.as_bytes())?;
            Some(symbols.iter().filter(move |s| s.name.as_bytes() == parent).map(move |s| (part.addr.get_offset(), s.addr.get_offset())))
        })
        .flatten()
        .collect()
}

/// A load image that errors on every read — handed to `build_translator` as the
/// placeholder before the real opened image replaces it (the C++ `DummyImg` /
/// e2e-gate shape).
struct NullLoad;

impl LoadImage for NullLoad {
    fn get_file_name(&self) -> &str {
        "null"
    }
    fn load_fill(&mut self, _ptr: &mut [u8], _addr: &Address) -> KunaResult<()> {
        Err(KunaError::data_unavail("null load image"))
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _adjust: i64) {}
}

/// Default the analysis-size bound (`load function`/`load addr` size 0 = the
/// function's natural extent), mirroring the C++ `IfcFuncload` / `IfcAddrrangeLoad`
/// unbounded follow.
pub const UNBOUNDED_SIZE: int4 = 0;

#[cfg(test)]
mod te_probe_tests {
    use super::reader_is_te_image;
    use kuna_analysis::loadimage_te::{synthetic::TeImage, TE_PROBE_LEN};
    use std::io::Cursor;

    #[test]
    fn the_probe_reads_only_the_bytes_it_needs() {
        let image = TeImage::thumb(&[0x07, 0x20, 0x70, 0x47]).build();
        let mut te = Cursor::new(image.as_slice());
        assert!(reader_is_te_image(&mut te).unwrap());
        assert_eq!(te.position(), TE_PROBE_LEN as u64);

        let mut object = Cursor::new(b"\x7fELFpayload".as_slice());
        assert!(!reader_is_te_image(&mut object).unwrap());
        assert_eq!(object.position(), TE_PROBE_LEN as u64);

        // Two ASCII letters are not a container: this file keeps the
        // unrecognized-input guidance rather than being claimed as TE.
        let mut prose = Cursor::new(b"VZ: a note about the build".as_slice());
        assert!(!reader_is_te_image(&mut prose).unwrap());

        let mut truncated = Cursor::new(b"VZ".as_slice());
        assert!(!reader_is_te_image(&mut truncated).unwrap());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_nested_frame_cannot_end_an_enclosing_provider_range() {
        let mut symbols = vec![(0xf80, 0x1000), (0x1040, 0x1060), (0x1100, 0x1120)];
        super::exclude_covered_symbols(&mut symbols, &[(0x1000, 0x1100), (0x1010, 0x1020)]);
        assert_eq!(symbols, [(0xf80, 0x1000), (0x1100, 0x1120)]);
    }

    #[test]
    fn source_lines_are_deferred_until_the_option_is_known() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut prog = super::bootstrap_from_object(
            root.join("decompiler/crates/kuna-analysis/tests/fixtures/cet_pie_x86_64").to_str().unwrap(), "",
            &[root.join("specs").to_string_lossy().into_owned()],
        ).unwrap();
        let (_, pending) = prog.pending_analysis.iter().find(|(id, _)| *id == "dwarf_lines").unwrap();
        assert!(pending.comments.is_empty());
        let (_, bytes, _) = prog.analysis_image.as_ref().unwrap();
        let expected = kuna_analysis::passes::run_dwarf_lines(bytes, prog.arch()).comments;
        assert!(!expected.is_empty());
        prog.arch_mut().analysis_dwarf_lines = true;
        prog.commit_pending_analysis().unwrap();
        let lines = || prog.arch().commentdb.comments().iter()
            .filter(|c| c.tp == kuna_decomp::comment::comment_type::USER2)
            .map(|c| (c.func_addr.get_offset(), c.addr.get_offset(), c.text.as_str()));
        assert!(lines().eq(expected.iter().map(|c| (c.func_addr, c.addr, c.text.as_str()))));
    }

    #[test]
    fn dwarf_locals_stay_with_their_owning_function() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut prog = super::bootstrap_from_object(
            root.join("decompiler/crates/kuna-analysis/tests/fixtures/fauxware").to_str().unwrap(), "",
            &[root.join("specs").to_string_lossy().into_owned()],
        ).unwrap();
        prog.commit_pending_analysis().unwrap();
        let at = prog.lookup_symbol("main").unwrap().get_offset();
        let int = prog.arch().types().get_base(4, type_metatype::TYPE_INT).unwrap();
        prog.dwarf_locals.insert(at, vec![("first".into(), int.clone(), -8)]);
        prog.dwarf_locals.insert(at + 16, vec![("other".into(), int, -8)]);
        assert_eq!(prog.dwarf_locals_for(at)[0].0, "first");
        assert_eq!(prog.dwarf_locals_for(at + 16)[0].0, "other");
        prog.remove_function(at).unwrap();
        assert!(prog.dwarf_locals_for(at).is_empty());
        assert_eq!(prog.dwarf_locals_for(at + 16)[0].0, "other");
    }

    #[test]
    fn function_assertion_index_shares_only_the_selected_report_slots() {
        use crate::assertsyntax::parse_directive;
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut prog = super::bootstrap_from_object(
            root.join("tests/fixtures/stated-jump/dispatch.elf").to_str().unwrap(), "",
            &[root.join("specs").to_string_lossy().into_owned()],
        ).unwrap();
        let jump = parse_directive("jumptable 401009 401020 401030 401050").unwrap();
        let mut directives = vec![jump; 1000];
        directives.insert(123, parse_directive("flow dispatch::401009 call").unwrap());
        prog.set_assertions(directives);
        let first = prog.local_directives();
        let next = prog.local_directives();
        assert_eq!(&*first.slots, &[123]);
        assert!(std::rc::Rc::ptr_eq(&first.slots, &next.slots));
        assert!(std::rc::Rc::ptr_eq(&first.all, &next.all));
        prog.set_assertions(Vec::new());
        assert!(prog.local_directives().slots.is_empty());
    }

    #[test]
    fn relocation_lookup_preserves_the_first_alias() {
        use kuna_analysis::loader::reloc_object::RelocSymbolInfo;
        let rows: Vec<_> = (0..20).map(|i| RelocSymbolInfo {
            name: format!("fn_{i}"), vma: i % 4, section_index: None, section_name: None,
            section_offset: None, binding: format!("binding_{i}"), undefined: i >= 4,
        }).collect();
        for records in [&rows[..7], &rows[..], &rows[..0]] {
            let lookup = super::relocation_lookup(records);
            for addr in 0..6 {
                assert_eq!(lookup(addr), records.iter().find(|r| r.vma == addr));
            }
        }
    }

    #[test]
    fn entry_name_and_origin_match_the_same_first_spelling() {
        use super::NameSource;
        let mut names = vec![(3, "main".to_owned()), (3, "alias".to_owned()), (1, "ctor".to_owned())];
        let origins = [
            (3, "alias".to_owned(), NameSource::SymbolTable),
            (3, "main".to_owned(), NameSource::LcMainConvention),
            (3, "main".to_owned(), NameSource::Declared),
        ];
        for extra in [0, 20] {
            names.extend((0..extra).map(|i| (100 + i, format!("init_{i}"))));
            let lookup = super::entry_name_lookup(&names, &origins);
            assert_eq!(lookup(3), Some(("main", NameSource::LcMainConvention)));
            assert_eq!(lookup(1), Some(("ctor", NameSource::Composed)));
            assert_eq!(lookup(99), None);
        }
    }

    /// Folded functions state their entry's prototype only where they agree:
    /// pointers to two types differ, and a third function does not settle it.
    #[test]
    fn folded_functions_that_disagree_leave_their_entry_unstated() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut prog = super::bootstrap_from_object(
            root.join("decompiler/crates/kuna-analysis/tests/fixtures/fauxware").to_str().unwrap(), "",
            &[root.join("specs").to_string_lossy().into_owned()],
        ).unwrap();
        prog.commit_pending_analysis().unwrap();
        let entry = prog.lookup_symbol("main").unwrap();
        let types = prog.arch().types_rc();
        let returning = |pointee| PrototypePieces {
            outtype: Some(types.get_type_pointer(8, pointee, 1).unwrap()),
            first_var_arg_slot: -1,
            ..Default::default()
        };
        let number = returning(types.get_base(4, type_metatype::TYPE_INT).unwrap());
        let text = returning(types.get_type_char(1).unwrap());
        let mut stated = |folded: &[&PrototypePieces]| {
            let folded = folded.iter().map(|&pieces| (entry.get_offset(), pieces.clone())).collect();
            super::park_dwarf_prototypes(&mut prog, entry.get_space().unwrap(), folded);
            prog.arch().symboltab.stated_prototype(&entry).is_some()
        };
        assert!(stated(&[&number, &number]));
        assert!(!stated(&[&number, &text]));
        assert!(!stated(&[&number, &text, &text]));
    }

    /// The built-in table declares an import, except `ptrace`, whose declaration
    /// is variadic where the table's is not; nothing else on the stream does.
    #[test]
    fn the_library_table_declares_every_import_but_ptrace() {
        let pieces = |name: &str, kuna_library_table| PrototypePieces {
            name: name.to_string(),
            kuna_library_table,
            ..Default::default()
        };
        assert!(super::declares_import(&pieces("puts", true)));
        assert!(!super::declares_import(&pieces("ptrace", true)));
        assert!(!super::declares_import(&pieces("_CIsin", false)));
    }

    use std::rc::Rc;

    use kuna_base::space::{spacetype, AddrSpace};
    use kuna_decomp::dtype::{type_metatype, TypeFactory};
    use kuna_decomp::fspec::PrototypePieces;
    use kuna_num::opcodes::OpCode;
    use kuna_num::pcoderaw::VarnodeData;

    use kuna_base::address::Address;
    use kuna_sleigh::translate::PcodeEmit;

    use super::{entry_name_rank, is_vtable_slot_name, replaces_slot_name, FixedRefSink, FixedRefs};

    struct WholeOp {
        opcode: OpCode,
        out: Option<VarnodeData>,
        ins: Vec<VarnodeData>,
    }

    fn emit(sink: &mut FixedRefSink, vma: u64, ops: Vec<WholeOp>) {
        let addr = Address::new(Rc::clone(sink.listed), vma);
        for op in ops {
            sink.dump(&addr, op.opcode, op.out.as_ref(), &op.ins);
        }
    }

    /// The analysis commit replaces a slot-index name with a real one, and nothing else.
    #[test]
    fn a_real_name_replaces_only_a_slot_index_name() {
        assert!(replaces_slot_name("shapes::Circle::~Circle", "vfunc_0"));
        assert!(replaces_slot_name("Box::Box", "vfunc_1"));
        for (name, existing) in [
            ("Box::vfunc_2", "vfunc_1"),
            ("Box::area", "draw"),
            ("Box::sub_1234", "vfunc_1"),
            ("area", "vfunc_1"),
        ] {
            assert!(!replaces_slot_name(name, existing), "{name} must not replace {existing}");
        }
    }

    /// A linked ELF reports its GOT import slots too; only a relocatable
    /// object's are committed outside the passes that own a linked image's.
    #[test]
    fn only_a_relocatable_objects_import_slots_are_stashed() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");
        let linked = format!("{root}/decompiler/crates/kuna-analysis/tests/fixtures/elf_gotdata_x86_64.so");
        let object = format!("{root}/tests/fixtures/mips-weak-imports/page-64-be.o");
        for (path, relocatable) in [(linked, false), (object, true)] {
            let image = kuna_analysis::loadimage_object::ObjectLoadImage::open(&path).unwrap();
            assert!(!image.import_slot_ranges().is_empty(), "{path}");
            assert_eq!(!image.reloc_sections().is_empty(), relocatable, "{path}");
            let stash = super::object_import_slot_stash(
                !image.reloc_sections().is_empty(),
                image.import_slot_ranges(),
            );
            assert_eq!(stash.is_some(), relocatable, "{path}");
            if let Some((pass, output)) = stash {
                assert_eq!(pass, "peimportcall");
                assert_eq!(output.externref, image.import_slot_ranges());
            }
        }
    }

    /// A throwaway `(ram, constant)` space pair; `ram` stands in for the default
    /// data space, exactly as `listing::xrefs`'s own tests build it.
    fn spaces() -> (Rc<AddrSpace>, Rc<AddrSpace>) {
        (
            Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR)),
            Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_CONSTANT)),
        )
    }

    fn vn(space: &Rc<AddrSpace>, offset: u64, size: u32) -> VarnodeData {
        VarnodeData { space: Some(Rc::clone(space)), offset, size }
    }

    /// Harvest `ops` as one instruction of length 4 at `vma`.
    fn harvest(ram: &Rc<AddrSpace>, vma: u64, ops: Vec<WholeOp>) -> FixedRefs {
        let mut refs = FixedRefs::default();
        let mut sink = FixedRefSink::new(&mut refs, ram);
        emit(&mut sink, vma, ops);
        sink.finish(vma + 4);
        refs
    }

    /// Ops are read before the length that judges them is known, and a decode
    /// that then fails must take back its own evidence but no earlier row's.
    #[test]
    fn an_instruction_settles_only_its_own_references() {
        let (ram, _) = spaces();
        let row = || {
            vec![
                op(OpCode::CPUI_COPY, None, vec![vn(&ram, 0x3000, 2)]),
                op(OpCode::CPUI_CBRANCH, None, vec![vn(&ram, 0x1008, 4)]),
                op(OpCode::CPUI_BRANCH, None, vec![vn(&ram, 0x2000, 4)]),
            ]
        };
        let mut refs = harvest(&ram, 0x1000, row());
        let mut second = FixedRefSink::new(&mut refs, &ram);
        emit(&mut second, 0x1004, row());
        second.finish(0x1008);
        assert_eq!(refs.flow_targets, [0x1008, 0x2000, 0x2000]);
        assert_eq!(refs.reads, [(0x3000, 2); 2]);
        assert!(!refs.falls_through);

        let mut failed = FixedRefSink::new(&mut refs, &ram);
        emit(&mut failed, 0x1008, row());
        failed.discard();
        assert_eq!(refs.flow_targets, [0x1008, 0x2000, 0x2000]);
        assert_eq!(refs.reads, [(0x3000, 2); 2]);
        assert!(refs.falls_through);
    }

    fn op(opcode: OpCode, out: Option<VarnodeData>, ins: Vec<VarnodeData>) -> WholeOp {
        WholeOp { opcode, out, ins }
    }

    /// (kuna, `linear-disassembly-silently-skips`) Where the straight line ends.
    /// Two BRANCHes are not dead ends: one into the constant space, which is
    /// p-code-relative and lands inside this same instruction, and one whose
    /// destination IS the fall-through address — SLEIGH gives the x86 get-PC
    /// idiom `E8 00000000` its own `goto rel32` constructor (`ia.sinc`), and a
    /// listing that reads that as a dead end loses the thread at the first
    /// instruction of most packer stubs.
    #[test]
    fn only_a_branch_that_leaves_the_instruction_ends_the_straight_line() {
        let (ram, cst) = spaces();
        let branch = |space: &Rc<AddrSpace>, target: u64| {
            op(OpCode::CPUI_BRANCH, None, vec![vn(space, target, 4)])
        };
        let plain = || op(OpCode::CPUI_COPY, None, vec![vn(&cst, 1, 4)]);
        let falls = |ops: Vec<WholeOp>| harvest(&ram, 0x1000, ops).falls_through;

        assert!(falls(vec![]), "no ops at all is a fall-through");
        assert!(falls(vec![plain()]));
        assert!(!falls(vec![branch(&ram, 0x2000)]), "an ordinary jmp ends it");
        assert!(falls(vec![branch(&ram, 0x2000), plain()]), "the LAST op decides");
        assert!(falls(vec![branch(&cst, 2)]), "p-code-relative, inside this instruction");
        assert!(falls(vec![branch(&ram, 0x1004)]), "`goto` to its own fall-through");
        assert!(!falls(vec![op(OpCode::CPUI_BRANCHIND, None, vec![vn(&ram, 0, 4)])]));
        assert!(!falls(vec![op(OpCode::CPUI_RETURN, None, vec![vn(&ram, 0, 4)])]));
        assert!(falls(vec![op(OpCode::CPUI_CALL, None, vec![vn(&ram, 0x2000, 4)])]));
    }

    /// The literal-pool read, in the two shapes SLEIGH spells one in: a `LOAD`
    /// off a constant address, and a direct memory varnode.
    #[test]
    fn a_fixed_address_read_is_reported_with_the_width_of_the_access() {
        let (ram, cst) = spaces();
        let load = op(
            OpCode::CPUI_LOAD,
            Some(vn(&cst, 0x100, 4)),
            vec![vn(&cst, ram.get_index() as u64, 8), vn(&cst, 0x8458, 4)],
        );
        assert_eq!(harvest(&ram, 0x8440, vec![load]).reads, vec![(0x8458, 4)]);

        let direct = op(OpCode::CPUI_COPY, None, vec![vn(&ram, 0x404018, 4)]);
        assert_eq!(harvest(&ram, 0x1000, vec![direct]).reads, vec![(0x404018, 4)]);

        // A `LOAD`'s address varnode is pointer-sized whatever the access is, so
        // the width has to come from the output: `ldrh r0,[0x1003c]` lifts to a
        // 4-byte `ram` address and a 2-byte load, and calling that a word would
        // fold four bytes for a halfword read.
        let narrow = op(
            OpCode::CPUI_LOAD,
            Some(vn(&cst, 0x100, 2)),
            vec![vn(&cst, 0x1b, 8), vn(&ram, 0x1003c, 4)],
        );
        assert_eq!(harvest(&ram, 0x10034, vec![narrow]).reads, vec![(0x1003c, 2)]);
    }

    #[test]
    fn a_pool_read_uses_the_listed_memory_and_its_word_size() {
        let (_, cst) = spaces();
        let code = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "code", false, 2, 2, 1, 0, 1, 1));
        let load = |id, word| op(
            OpCode::CPUI_LOAD,
            Some(vn(&cst, 0, 2)),
            vec![vn(&cst, id, 8), vn(&cst, word, 2)],
        );
        let direct = op(OpCode::CPUI_COPY, None, vec![vn(&code, 0x302, 2)]);
        let refs = harvest(&code, 0x200, vec![load(2, 0x180), load(1, 0x180), direct]);
        assert_eq!(refs.reads, [(0x300, 2), (0x302, 2)]);
    }

    /// The `in0` of a `LOAD`/`STORE`/`CALLOTHER` is a space id, and of a flow op
    /// a destination; neither is an address that was read.
    #[test]
    fn a_target_slot_is_never_a_read() {
        let (ram, cst) = spaces();
        let store = op(
            OpCode::CPUI_STORE,
            None,
            vec![vn(&cst, 0x1b, 8), vn(&ram, 0x404018, 4), vn(&cst, 7, 4)],
        );
        assert!(harvest(&ram, 0x1000, vec![store]).reads.is_empty());
        let call = op(OpCode::CPUI_CALL, None, vec![vn(&ram, 0x2000, 4)]);
        let got = harvest(&ram, 0x1000, vec![call]);
        assert!(got.reads.is_empty());
        assert_eq!(got.flow_targets, vec![0x2000]);
    }

    /// Every conditionally-executed ARM instruction lowers to a `CBRANCH` over
    /// its own body, so its successor is named by a flow op whatever it is.
    /// Counted, that marks the word after each predicated instruction as a
    /// branch label — and a literal pool is a run of them, so `andeq` at
    /// 0x1000c would veto the pool word at 0x10010.
    #[test]
    fn an_instructions_own_fall_through_is_not_a_branch_target() {
        let (ram, _cst) = spaces();
        let skip = op(OpCode::CPUI_CBRANCH, None, vec![vn(&ram, 0x10010, 4)]);
        assert!(harvest(&ram, 0x1000c, vec![skip]).flow_targets.is_empty());
        // A real branch to anywhere else is kept.
        let real = op(OpCode::CPUI_CBRANCH, None, vec![vn(&ram, 0x83d0, 4)]);
        assert_eq!(harvest(&ram, 0x1000c, vec![real]).flow_targets, vec![0x83d0]);
    }


    /// Which of an entry's names `function_entries_canonical` reports.
    fn wins<'a>(a: &'a str, b: &'a str) -> &'a str {
        if entry_name_rank(a).cmp(&entry_name_rank(b)).then_with(|| a.cmp(b)).is_le() {
            a
        } else {
            b
        }
    }

    /// (kuna, `pe-function-inventory-labels`) A vtable-slot-index name is structural:
    /// a real method name at the same address outranks it however long that name is.
    /// Before, only the length tie-break separated them, so which name a PE inventory
    /// reported turned on a one-character accident — `std::basic_streambuf::showmanyc`
    /// lost to `std::basic_stringbuf::vfunc_5` while the shorter `uflow` next door kept
    /// its own name.
    #[test]
    fn a_real_method_name_outranks_its_vtable_slot_index() {
        for (real, slot) in [
            ("std::basic_streambuf::showmanyc", "std::basic_stringbuf::vfunc_5"),
            ("std::basic_streambuf::uflow", "std::basic_stringbuf::vfunc_7"),
            ("Shape::perimeter", "Circle::vfunc_2"),
            ("Widget::render", "Widget::vfunc_for_Drawable_2"),
            // The real name being much the longer of the two is the whole point.
            ("Widget::an_extremely_long_method_name", "Widget::vfunc_0"),
        ] {
            assert_eq!(wins(real, slot), real, "{real} must outrank {slot}");
        }
    }

    /// The slot name still beats an engine placeholder — it is structural, not useless.
    #[test]
    fn a_vtable_slot_index_still_outranks_a_placeholder() {
        for placeholder in ["sub_140002c2c", "FUN_140002c2c", "func_140002c2c"] {
            assert_eq!(wins("std::bad_alloc::vfunc_0", placeholder), "std::bad_alloc::vfunc_0");
        }
    }

    /// Only `<Class>::vfunc[_for_<Base>]_<digits>` is a slot name. The unindexed labels
    /// are DATA symbols, and a suffix without an index names a base subobject, not a slot.
    #[test]
    fn only_an_indexed_slot_name_is_structural() {
        assert!(is_vtable_slot_name("Box::vfunc_0"));
        assert!(is_vtable_slot_name("std::basic_stringbuf::vfunc_11"));
        assert!(is_vtable_slot_name("shapes::Widget::vfunc_for_Drawable_2"));
        assert!(is_vtable_slot_name("Widget::vfunc_at_20_0"));
        for not_a_slot in [
            "Box::vftable",
            "Box::vtable",
            "Box::vtable_3",
            "Widget::vfunc_for_Drawable",
            "Widget::vfunc_for_Drawable_",
            "Box::vfunc_",
            "Box::vfunc_1a",
            "vfunc_0",
            "::vfunc_0",
            "vtable_3",
        ] {
            assert!(!is_vtable_slot_name(not_a_slot), "{not_a_slot} is not a slot name");
        }
    }
}

#[cfg(test)]
mod symbolstream_tests {
    use std::rc::Rc;

    use kuna_base::address::Address;
    use kuna_base::space::{spacetype, AddrSpace};

    use super::{EntryProvenance, NameOrigin, NameSource, ProgramSymbol, SymbolStream};

    fn space() -> Rc<AddrSpace> {
        Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR))
    }

    fn sym(sp: &Rc<AddrSpace>, name: &str, off: u64) -> ProgramSymbol {
        ProgramSymbol {
            ordinal: 0,
            name: name.to_string(),
            addr: Address::new(Rc::clone(sp), off),
            object_location: None,
            binding: None,
            provenance: EntryProvenance::Mapped,
            origin: Some(NameOrigin::new(NameSource::SymbolTable)),
        }
    }

    fn register(stream: &mut SymbolStream, sp: &Rc<AddrSpace>, name: &str, off: u64) {
        stream.remove_name(name);
        stream.push(sym(sp, name, off));
    }

    fn names(stream: &SymbolStream) -> Vec<&str> {
        stream.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn stdarg_clash_keeps_the_first_live_registration() {
        let sp = space();
        let mut stream = SymbolStream::from_loader(vec![
            sym(&sp, "va_copy", 1), sym(&sp, "va_start", 2), sym(&sp, "va_copy", 3),
        ]);
        assert_eq!(stream.stdarg_clash(), Some("va_copy"));
        stream.remove_name_at("va_copy", &Address::new(sp.clone(), 1));
        assert_eq!(stream.stdarg_clash(), Some("va_start"));
        register(&mut stream, &sp, "va_start", 4);
        assert_eq!(stream.stdarg_clash(), Some("va_copy"));
        stream.remove_name("va_start");
        stream.remove_name("va_copy");
        assert_eq!(stream.stdarg_clash(), None);
    }

    /// Registering a name drops EVERY earlier record of it and appends the new
    /// one last — the `retain` + `push` contract the name index replaced.
    #[test]
    fn register_replaces_every_prior_record_of_the_name() {
        let sp = space();
        let mut stream = SymbolStream::from_loader(vec![
            sym(&sp, "a", 1),
            sym(&sp, "dup", 2),
            sym(&sp, "b", 3),
            sym(&sp, "dup", 4),
        ]);
        assert_eq!(names(&stream), ["a", "dup", "b", "dup"]);
        assert_eq!(stream.len(), 4);

        register(&mut stream, &sp, "dup", 9);
        assert_eq!(names(&stream), ["a", "b", "dup"], "both `dup` records go, the new one lands last");
        assert_eq!(stream.len(), 3);
        assert_eq!(stream.lookup("dup").unwrap().addr.get_offset(), 9);
    }

    /// A name the loader read twice resolves to the FIRST record, matching the
    /// `iter().find()` this replaced.
    #[test]
    fn lookup_returns_the_first_record_of_a_duplicated_name() {
        let sp = space();
        let stream = SymbolStream::from_loader(vec![sym(&sp, "dup", 1), sym(&sp, "dup", 2)]);
        assert_eq!(stream.lookup("dup").unwrap().addr.get_offset(), 1);
        assert!(stream.lookup("absent").is_none());
    }

    /// The provenance probe reads the record of that name AT that address, not
    /// merely the first record of the name.
    #[test]
    fn lookup_at_selects_by_address_not_just_by_name() {
        let sp = space();
        let mut stream = SymbolStream::from_loader(vec![sym(&sp, "dup", 1)]);
        let mut second = sym(&sp, "dup", 2);
        second.provenance = EntryProvenance::UndefinedExternal;
        stream.push(second);

        let at_two = stream.lookup_at("dup", &Address::new(Rc::clone(&sp), 2)).unwrap();
        assert_eq!(at_two.provenance, EntryProvenance::UndefinedExternal);
        assert!(stream.lookup_at("dup", &Address::new(Rc::clone(&sp), 3)).is_none());
        assert!(stream.lookup_at("absent", &Address::new(Rc::clone(&sp), 1)).is_none());
    }

    /// However many times a name is re-registered, exactly one record stays live,
    /// and the tombstones neither leak into iteration nor pile up without bound.
    #[test]
    fn repeated_registration_keeps_one_live_record() {
        let sp = space();
        let mut stream = SymbolStream::default();
        for off in 1..=500 {
            register(&mut stream, &sp, "f", off);
        }
        register(&mut stream, &sp, "g", 999);
        assert_eq!(names(&stream), ["f", "g"]);
        assert_eq!(stream.len(), 2);
        assert_eq!(stream.lookup("f").unwrap().addr.get_offset(), 500);
        assert!(stream.records.len() < 128, "tombstones must be reclaimed, not accumulated");
    }

    /// Compaction renumbers every slot, so the index must survive it. Moving
    /// `keep0` to the end first makes every other record shift, so a stale slot
    /// resolves to its NEIGHBOUR rather than harmlessly to itself.
    #[test]
    fn compaction_preserves_order_and_the_index() {
        let sp = space();
        let mut stream = SymbolStream::default();
        for i in 0..100u64 {
            stream.push(sym(&sp, &format!("keep{i}"), i));
        }
        register(&mut stream, &sp, "keep0", 1_000);
        for off in 0..200u64 {
            register(&mut stream, &sp, "churn", 10_000 + off);
        }

        let expected: Vec<String> = (1..100u64)
            .map(|i| format!("keep{i}"))
            .chain(["keep0".to_string(), "churn".to_string()])
            .collect();
        assert_eq!(names(&stream), expected);
        assert_eq!(stream.len(), 101);
        for name in &expected {
            assert_eq!(stream.lookup(name).map(|r| r.name.as_str()), Some(name.as_str()));
        }
        assert_eq!(stream.lookup("keep73").unwrap().addr.get_offset(), 73);
        assert_eq!(stream.lookup("keep0").unwrap().addr.get_offset(), 1_000);
        assert_eq!(stream.lookup("churn").unwrap().addr.get_offset(), 10_199);
    }
}
