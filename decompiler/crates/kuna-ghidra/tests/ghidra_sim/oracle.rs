//! ghidra-sim v1: a mock-Java [`AnswerSource`] backed by kuna's OWN analysis
//! of a real vendored ELF.
//!
//! The sim plays the Java host's role with real program facts:
//!
//! | query | answer source |
//! |---|---|
//! | getPcode | the oracle's real Sleigh (`one_instruction` re-encoded as the wire `<inst>`) |
//! | getBytes | `ConsoleProgram::read_bytes` (the same `ObjectLoadImage` the CLI reads) |
//! | getCodeLabel | `ConsoleProgram::function_named_at` (the committed symbol set) |
//! | getRegister / getRegisterName | the real Sleigh's register table |
//! | getUserOpName | the real Sleigh's userop table |
//! | getComments | empty `<commentdb>` (always written, like Java) |
//! | getTrackedRegisters | empty `<tracked_pointset>` (always written, like Java) |
//! | getStringData | program bytes NUL-scanned + the biased size header |
//! | isNameUsed | constant `f` |
//! | getNamespacePath | the `<parent>` chain of a function's `::`-qualified name |
//! | getMappedSymbols | `<function>` / `<symbol>` / `<hole>` from the committed facts; Java's `<externrefsymbol>` at a PE import slot |
//! | getExternalRef | the `<function>` an import slot resolves to, mapped at the slot |
//!
//! ### PHASE-3 SEAM
//! `getMappedSymbols`/`getExternalRef` answer empty in v1, which is exactly
//! what makes today's `sub_ADDR`/`dat_ADDR`/raw-register output measurable.
//! Phase 3 plugs a `<mapsym>` encoder into [`SimOracle::respond`] at the
//! marked arms (building `<doc><mapsym><function|symbol…><addr><rangelist>`
//! from `ConsoleProgram::function_named_at`/`global_data_symbols`), after
//! which the pinned `getMappedSymbols == 0` / placeholder-rate numbers in
//! `ghidra_sim_e2e.rs` FLIP.  `getDataType`/`getNamespacePath` are the same
//! kind of seam (they need the Phase-3 `<type>` encoder / namespace model).
//!
//! The tspec is GENERATED from the loaded Sleigh's `AddrSpaceManager`
//! ([`generate_tspec`]), so the sim's packed space indices and the process's
//! tspec-derived indices agree **by construction** — the deepest interop
//! invariant of the packed protocol.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::KunaError;
use kuna_base::address::{ATTRIB_FIRST, ATTRIB_LAST, ELEM_RANGELIST};
use kuna_base::marshal::{
    Decoder, ElementId, Encoder, PackedDecode, PackedEncode, ATTRIB_ID, ATTRIB_INDEX,
    ATTRIB_METATYPE, ATTRIB_MODEL, ATTRIB_NAME, ATTRIB_NAMELOCK, ATTRIB_OFFSET, ATTRIB_READONLY,
    ATTRIB_SIZE, ATTRIB_TYPE, ATTRIB_TYPELOCK, ATTRIB_VAL, ELEM_SYMBOL, ELEM_VOID,
};
use kuna_base::space::{spacetype, AddrSpaceManager, RegisterLookup};
use kuna_num::opcodes::{OpCode, OpcodeEncoder};
use kuna_num::pcoderaw::{VarnodeData, ELEM_SPACEID};
use kuna_sleigh::translate::{PcodeEmit, Translate, ATTRIB_CODE, ELEM_OP};

use kuna_console::engine::{Bootstrap, ConsoleProgram};
use kuna_decomp::comment::ELEM_COMMENTDB;
use kuna_decomp::decompile_drive::print_c;
use kuna_decomp::dtype::{type_metatype, Datatype, DatatypeKind, ELEM_TYPEREF};
use kuna_decomp::fspec::PrototypePieces;
use kuna_decomp::funcdata_encode::ELEM_FUNCTION;
use kuna_decomp::inject_sleigh::SleighInjectEngine;
use kuna_decomp::options::{OptionDatabase, KUNA_OPTION_NAMES};
use kuna_decomp::pcodeinject::{
    InjectContext, CALLFIXUP_TYPE, CALLOTHERFIXUP_TYPE, ELEM_CONTEXT,
};
use kuna_decomp::prettyprint::ids::{ELEM_FIELD, ELEM_TYPE};
use kuna_decomp::remote_provider::{
    ATTRIB_CAT, ATTRIB_DOTDOTDOT, ATTRIB_EXTRAPOP, ATTRIB_LOCK, ATTRIB_MAIN, ATTRIB_NORETURN,
    ATTRIB_VOIDLOCK, ELEM_EXTERNREFSYMBOL, ELEM_HASH, ELEM_HOLE, ELEM_LOCALDB, ELEM_MAPSYM,
    ELEM_PARENT,
    ELEM_PROTOTYPE, ELEM_RETURNSYM, ELEM_SCOPE, ELEM_SYMBOLLIST,
};
use kuna_ghidra::ids::{
    ATTRIB_MAXSIZE, ELEM_COMMAND_GETBYTES, ELEM_COMMAND_GETCALLFIXUP,
    ELEM_COMMAND_GETCALLOTHERFIXUP, ELEM_COMMAND_GETCODELABEL, ELEM_COMMAND_GETCOMMENTS,
    ELEM_COMMAND_GETCPOOLREF, ELEM_COMMAND_GETDATATYPE, ELEM_COMMAND_GETEXTERNALREF,
    ELEM_COMMAND_GETMAPPEDSYMBOLS, ELEM_COMMAND_GETNAMESPACEPATH, ELEM_COMMAND_GETPCODE,
    ELEM_COMMAND_GETREGISTER, ELEM_COMMAND_GETREGISTERNAME, ELEM_COMMAND_GETSTRINGDATA,
    ELEM_COMMAND_GETTRACKEDREGISTERS, ELEM_COMMAND_GETUSEROPNAME, ELEM_COMMAND_ISNAMEUSED,
    ELEM_UNIMPL,
};
use kuna_ghidra::protocol::{nibble_expand, string_data_size_header};
use kuna_sleigh::globalcontext::ELEM_TRACKED_POINTSET;

use super::{resp_bytes, resp_empty, resp_exception, resp_string, AnswerSource, QUERY_COMMAND_IDS};

/// `<inst>` — the getPcode response root (ELEM_INST, kuna-decomp
/// pcodeinject.rs; the numeric id is the wire contract).
pub const ELEM_INST: ElementId = ElementId::new("inst", 98);

/// The repository root (the tests run from the crate directory).
pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("repo root resolves")
}

/// A recording `PcodeEmit` capturing each op `one_instruction` produces.
#[derive(Default)]
pub struct RecordEmit {
    pub ops: Vec<(OpCode, Option<VarnodeData>, Vec<VarnodeData>)>,
}
impl PcodeEmit for RecordEmit {
    fn dump(
        &mut self,
        _addr: &Address,
        opc: OpCode,
        outvar: Option<&VarnodeData>,
        vars: &[VarnodeData],
    ) {
        self.ops.push((opc, outvar.cloned(), vars.to_vec()));
    }
}

/// Per-query traffic log (the behavioral-fingerprint pins).
#[derive(Debug, Default)]
pub struct QueryLog {
    /// Total queries by command element id.
    pub counts: BTreeMap<u32, u64>,
    /// Every getPcode address, in wire order (repeat asks included).
    pub pcode_addrs: Vec<u64>,
    /// Distinct addresses the sim decoded successfully.
    pub decoded_insts: BTreeSet<u64>,
    /// Every getRegister name asked for, in wire order (repeats included).
    pub register_probes: Vec<String>,
    /// The subset of [`QueryLog::register_probes`] the language does not
    /// define — each one is a thrown `No Register Defined` in real Ghidra and
    /// an `Unexpected Exception` ERROR record in its log.
    pub register_probe_failures: Vec<String>,
}

/// The real-ELF mock-Java answer source (see the module docs).
pub struct SimOracle {
    pub prog: ConsoleProgram,
    /// The oracle Sleigh's address-space manager — shared space identities
    /// for every packed encode/decode the sim performs.
    pub manager: Rc<AddrSpaceManager>,
    pub big_endian: bool,
    pub unique_base: u64,
    /// The Sleigh's userop table, served index-by-index to the probe loop.
    pub user_ops: Vec<String>,
    /// Every register name of the language (the badness-scanner harvest).
    pub register_names: BTreeSet<String>,
    pub log: QueryLog,
    /// PHASE-3 SEAM (flushNative semantics): a label override consulted before
    /// the program lookup, letting a test change a "Java-side" symbol answer
    /// between decompiles to prove cache clearing.
    pub label_overrides: BTreeMap<u64, String>,
    /// Packed getDataType answers supplied by the simulated Ghidra type manager.
    pub type_overrides: BTreeMap<String, Vec<u8>>,
    /// Committed global data symbols keyed by start VMA: `(name, byte size)`.
    /// The `<mapsym><symbol>` answer source.
    pub data_symbols: BTreeMap<u64, (String, i64)>,
    /// Declared (locked) callee prototypes keyed by entry offset — the
    /// analysis-committed libproto/DWARF signatures the CLI path consumes; the
    /// `<mapsym><function><prototype>` answer source.
    pub callee_pieces: BTreeMap<u64, PrototypePieces>,
    /// Entry offsets whose localdb includes Java's AUTO hidden-return parameter.
    pub hidden_return_overrides: BTreeSet<u64>,
    /// Entry offsets the "Java side" marks no-return on top of the program's
    /// own (a user's Edit Function: No Return).
    pub noreturn_overrides: BTreeSet<u64>,
    /// Entry offsets whose prototype uses custom variable storage.
    pub custom_storage_overrides: BTreeSet<u64>,
    /// Entry offsets whose parameter records should carry address storage.
    pub parameter_address_overrides: BTreeSet<u64>,
    /// Entry offsets whose custom return should carry explicit RAX storage.
    pub custom_return_address_overrides: BTreeSet<u64>,
    /// Real register storage for the x86-64 parameter stream.
    parameter_registers: Vec<VarnodeData>,
    return_register: Option<VarnodeData>,
    /// Read-only image ranges (READONLY|CODE sections) — the `<hole>`
    /// mutability source (the CLI paints the same const-ness from ELF flags).
    pub readonly_ranges: Vec<(u64, u64)>,
    /// PHASE-3 SEAM (host context): tracked-register values the "Java side"
    /// reports on TOP of the pspec defaults (a user 'Set Register Value'),
    /// served by the getTrackedRegisters answer — lets a test prove a
    /// host-side context fact changes the output.
    pub tracked_overrides: Vec<kuna_sleigh::globalcontext::TrackedContext>,
    /// PHASE-4 SEAM (rename/retype persistence): host-committed non-parameter
    /// locals served in the function's `<localdb>` (keyed by entry offset) —
    /// the shape Java's `LocalSymbolMap.grabFromFunction` produces after
    /// `HighFunctionDBUtil.updateDBVariable` wrote a user rename/retype to
    /// the database.  Lets a test prove the GUI rename SURVIVES the
    /// event-driven re-decompile.
    pub local_var_overrides: BTreeMap<u64, Vec<HostLocalVar>>,
    /// Force the getPcodeInject answer down one of the host's two failure
    /// paths instead of lifting the payload (`None` = answer for real).
    pub inject_fault: Option<InjectFault>,
    /// The compiler spec registerProgram sends (Ghidra picks it per image:
    /// `x86-64-win.cspec` for a PE).
    pub cspec: String,
    /// The processor spec registerProgram sends (`x86.pspec` for an x86-32
    /// image).
    pub pspec: String,
    /// The extrapop Java sends in a function's `<prototype>`, keyed by entry
    /// offset: the purge Ghidra's analysis read off the function's `ret n` plus
    /// the model's stack shift (`FunctionPrototype.grabFromFunction`). A
    /// function with no declared pieces is served with the unlocked prototype
    /// of a `SourceType.DEFAULT` signature.
    pub extrapop_overrides: BTreeMap<u64, i64>,
    /// String data the "Java side" has defined, keyed by start VMA:
    /// `(label, character size, byte length)`, answered as Ghidra's string
    /// analyzer leaves it (a read-only, type-locked character array).
    pub string_symbols: BTreeMap<u64, (String, i32, i64)>,
    /// Host namespace ids handed out so far: id -> path, outermost first.
    pub namespaces: BTreeMap<u64, Vec<String>>,
    /// Call-fixups the host tagged onto functions by entry offset (Ghidra's
    /// Call-Fixup Installer, `Function.setCallFixup`): served as the
    /// `<inject>` of the function's `<prototype>`.
    pub call_fixup_overrides: BTreeMap<u64, String>,
    /// A packed `<optionslist>` the session sends with setOptions after
    /// setAction, as `DecompInterface` replays its options (`None` = none).
    pub wire_options: Option<Vec<u8>>,
    /// What `KUNA_GHIDRA_OPTIONS` holds for the session.
    pub user_options: String,
}

/// The two ways `DecompileCallback.getPcodeInject` declines to answer, which
/// reach the engine as different wire shapes and must not be conflated.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InjectFault {
    /// The name is not in the host's `PcodeInjectLibrary`: a thrown
    /// `NotFoundException` (DecompileCallback.java:296-299).
    NotFound,
    /// No instruction at `baseAddr`, or the payload lifted to nothing: the
    /// callback returns without encoding, so Java writes an EMPTY response
    /// (DecompileCallback.java:311-316 and :331-333).
    NoPcode,
}

/// One host-committed local for [`SimOracle::local_var_overrides`].
#[derive(Clone)]
pub struct HostLocalVar {
    /// The (user-chosen) name; served namelocked.
    pub name: String,
    /// Storage space name.
    pub space: String,
    /// Storage offset.
    pub offset: u64,
    /// Storage size in bytes.
    pub size: i64,
    /// First-use code offset (the uselimit rangelist start); `None` = an
    /// address-tied (whole-function) local, served with an empty rangelist.
    pub first_use: Option<u64>,
    /// A DYNAMIC (hash) entry instead of `<addr>` storage — what Java writes
    /// for every `requiresDynamicStorage` variable (unique-space
    /// representatives, `splitOutMergeGroup` products).  0 = mapped storage.
    pub hash: u64,
    /// Served typelocked?  Java's `grabFromFunction` sends `typelock=false`
    /// for an `Undefined`-typed DB local — the shape a plain GUI RENAME
    /// produces (`updateDBVariable(name, null)`), which kuna must keep as a
    /// name RECOMMENDATION; `true` is the retype shape (a real type), which
    /// survives as a seeded Symbol.
    pub typelock: bool,
}

impl SimOracle {
    /// Bootstrap the oracle over a vendored ELF, exactly as `kuna decompile`
    /// does in-process: `load file` → the CLI's default options (`listing on` +
    /// the size-resolved mode preset) → `read symbols`.
    ///
    /// Required fixtures and compiled processor specs must load successfully.
    pub fn bootstrap(binary: &Path) -> SimOracle {
        let root = repo_root();
        let spec_roots = vec![root.join("specs").to_str().unwrap().to_string()];
        let bin = binary.to_str().expect("UTF-8 fixture path").to_string();
        let size = std::fs::metadata(&bin).expect("fixture size").len();
        let (_, overrides) = kuna_decomp::modes::resolve_overrides_for_size(None, size)
            .expect("auto mode resolves");
        let mut load = kuna_decomp::kuna_loadoptions::LoadOptions::from_env();
        for &(name, value) in &overrides {
            match name {
                "macho-arm64e" => load.macho_arm64e = value == "on",
                "ppc32picimports" => {
                    load.ppc32picimports = kuna_decomp::kuna_ppc32picimports::Mode::parse(value)
                        .expect("PPC32 preset value");
                }
                _ => {}
            }
        }
        let mut prog = Bootstrap::new(spec_roots.as_slice()).options(&load).object(&bin)
            .expect("bootstrap fixture with built processor specs");
        apply_cli_default_options(&mut prog, &overrides);
        prog.commit_pending_analysis()
            .expect("read symbols (analysis commit) must succeed");

        let translate = prog.arch().translate();
        let manager = translate.manager_rc();
        let sleigh = translate.as_sleigh().expect("oracle engine is a Sleigh");
        let big_endian = sleigh.is_big_endian();
        let unique_base = sleigh.get_unique_base() as u64;
        let mut user_ops = Vec::new();
        sleigh.get_user_op_names(&mut user_ops);
        #[allow(clippy::mutable_key_type)] // AddrSpace interior mutability does not affect Ord
        let mut reglist: BTreeMap<VarnodeData, String> = BTreeMap::new();
        sleigh.get_all_registers(&mut reglist);
        let register_names: BTreeSet<String> = reglist.into_values().collect();
        let parameter_registers = [b"RDI".as_slice(), b"RSI", b"RDX", b"RCX", b"R8", b"R9"]
            .into_iter()
            .filter_map(|name| sleigh.get_register_varnode(name).ok())
            .collect();
        let return_register = sleigh.get_register_varnode(b"RAX").ok();

        let data_symbols: BTreeMap<u64, (String, i64)> = prog
            .global_data_symbols()
            .into_iter()
            .map(|(name, vma, size)| (vma, (name, size.max(1))))
            .collect();
        let callee_pieces: BTreeMap<u64, PrototypePieces> = prog
            .arch()
            .symboltab
            .build_callee_proto_pieces()
            .into_iter()
            .map(|(_, off, pieces)| (off, pieces))
            .collect();
        use kuna_sleigh::loadimage::section_flags;
        let readonly_ranges: Vec<(u64, u64)> = prog
            .sections()
            .into_iter()
            .filter(|(_, _, flags)| {
                (flags & (section_flags::READONLY | section_flags::CODE)) != 0
                    && (flags & (section_flags::UNALLOC | section_flags::NOLOAD)) == 0
            })
            .map(|(vma, size, _)| (vma, vma + size.saturating_sub(1)))
            .collect();

        SimOracle {
            prog,
            manager,
            big_endian,
            unique_base,
            user_ops,
            register_names,
            log: QueryLog::default(),
            label_overrides: BTreeMap::new(),
            type_overrides: BTreeMap::new(),
            data_symbols,
            callee_pieces,
            hidden_return_overrides: BTreeSet::new(),
            noreturn_overrides: BTreeSet::new(),
            custom_storage_overrides: BTreeSet::new(),
            parameter_address_overrides: BTreeSet::new(),
            custom_return_address_overrides: BTreeSet::new(),
            parameter_registers,
            return_register,
            readonly_ranges,
            tracked_overrides: Vec::new(),
            local_var_overrides: BTreeMap::new(),
            inject_fault: None,
            cspec: "x86-64-gcc.cspec".to_string(),
            pspec: "x86-64.pspec".to_string(),
            extrapop_overrides: BTreeMap::new(),
            string_symbols: BTreeMap::new(),
            namespaces: BTreeMap::new(),
            call_fixup_overrides: BTreeMap::new(),
            wire_options: None,
            user_options: String::new(),
        }
    }

    /// The primary label the "Java side" knows at an address (a function name
    /// from the committed symbol set; the override map wins).  Public so the
    /// harness asserts the name echo against exactly what the sim SERVED —
    /// including a test-injected `label_overrides` entry — rather than against
    /// the underlying program lookup.
    pub fn code_label(&self, offset: u64) -> Option<String> {
        if let Some(over) = self.label_overrides.get(&offset) {
            return Some(over.clone());
        }
        self.prog.function_named_at(offset)
    }

    /// Re-encode one really-translated instruction as the wire `<inst>`
    /// document (`<inst offset=len><addr/><op>…</inst>` — the exact shape
    /// `GhidraTranslate::one_instruction` decodes).
    fn inst_doc(&self, addr: &Address, len: i32, emit: &RecordEmit) -> Vec<u8> {
        let mut doc = Vec::new();
        {
            let mut e = PackedEncode::new(&mut doc);
            e.open_element(&ELEM_INST);
            e.write_signed_integer(&ATTRIB_OFFSET, len as i64);
            addr.encode(&mut e).expect("pc addr encodes");
            for (opc, out, ins) in &emit.ops {
                e.open_element(&ELEM_OP);
                e.write_signed_integer(&ATTRIB_SIZE, ins.len() as i64);
                e.write_opcode(&ATTRIB_CODE, *opc);
                match out {
                    Some(v) => encode_varnode(&mut e, v),
                    None => {
                        e.open_element(&ELEM_VOID);
                        e.close_element(&ELEM_VOID);
                    }
                }
                for (slot, v) in ins.iter().enumerate() {
                    // LOAD/STORE input 0 is the encoded space-id constant; the
                    // wire form is `<spaceid name=…>` (PcodeOpRaw::decode maps
                    // it back to the constant-space index form).
                    let is_spaceid = slot == 0
                        && matches!(opc, OpCode::CPUI_LOAD | OpCode::CPUI_STORE);
                    if is_spaceid {
                        let spc = v
                            .get_space_from_const(&self.manager)
                            .expect("spaceid constant resolves");
                        e.open_element(&ELEM_SPACEID);
                        e.write_space(&ATTRIB_NAME, &spc);
                        e.close_element(&ELEM_SPACEID);
                    } else {
                        encode_varnode(&mut e, v);
                    }
                }
                e.close_element(&ELEM_OP);
            }
            e.close_element(&ELEM_INST);
        }
        doc
    }

    /// getCallOtherFixup / getCallFixup: the `DecompileCallback.getPcodeInject`
    /// role — decode the `<context>` the engine sent, lift the named payload
    /// against it with the oracle's OWN (locally compiled) inject library, and
    /// answer the `<inst>`.
    ///
    /// The host's three answers are distinct and the sim keeps them so: an
    /// unregistered name THROWS a `NotFoundException` frame, a missing
    /// instruction or an empty lift answers EMPTY, and only a real lift answers
    /// a document.  Under the upstream contract an empty response IS a failure,
    /// so answering everything empty would make a working engine look broken.
    fn answer_inject(&self, el: u32, dec: &mut PackedDecode) -> Vec<u8> {
        let name = dec.read_string_id(&ATTRIB_NAME).expect("inject name");
        let ptype = if el == ELEM_COMMAND_GETCALLFIXUP.get_id() {
            CALLFIXUP_TYPE
        } else {
            CALLOTHERFIXUP_TYPE
        };
        let mut ctx = decode_inject_context(dec);
        let baseaddr = ctx.baseaddr.clone().expect("<context> carries a baseaddr");
        let not_found = || {
            resp_exception(
                "ghidra.util.exception.NotFoundException",
                &format!(
                    "No p-code injection with name: {}",
                    String::from_utf8_lossy(&name)
                ),
            )
        };
        match self.inject_fault {
            Some(InjectFault::NotFound) => return not_found(),
            Some(InjectFault::NoPcode) => return resp_empty(),
            None => {}
        }

        let arch = self.prog.arch();
        let id = arch.pcodeinjectlib.base.get_payload_id(ptype, &name);
        if id < 0 {
            return not_found();
        }
        let sleigh = arch
            .translate()
            .as_sleigh()
            .expect("oracle engine is a Sleigh");
        // Java re-derives nextAddr from the real instruction's default
        // fall-through, and answers empty when there is no instruction there
        // (DecompileCallback.java:311-320).
        let mut probe = RecordEmit::default();
        let len = match sleigh.one_instruction(&mut probe, &baseaddr) {
            Ok(len) => len,
            Err(_) => return resp_empty(),
        };
        ctx.nextaddr = Some(&baseaddr + len as i64);

        let payload = arch.pcodeinjectlib.get_payload(id);
        let Some(tpl) = arch.pcodeinjectlib.get_tpl(id) else {
            return resp_empty();
        };
        let engine = SleighInjectEngine::new(
            Rc::clone(arch.manage().get_constant_space().expect("const space")),
            Rc::clone(arch.manage().get_unique_space().expect("unique space")),
            Rc::clone(arch.manage().get_default_code_space().expect("code space")),
        );
        let mut emit = RecordEmit::default();
        if engine.emit_payload(payload, tpl, &mut ctx, &mut emit).is_err() {
            return resp_empty();
        }
        resp_string(&self.inst_doc(&baseaddr, len, &emit))
    }

    /// getPcode: really translate the instruction at `addr` with the oracle
    /// Sleigh and answer the re-encoded `<inst>`; `<unimpl>` on an unimplemented
    /// instruction; empty (the caller's BadDataError) when decode fails.
    fn answer_pcode(&mut self, dec: &mut PackedDecode) -> Vec<u8> {
        let addr = Address::decode(dec).expect("getPcode carries an <addr>");
        self.log.pcode_addrs.push(addr.get_offset());
        let mut emit = RecordEmit::default();
        let result = {
            let sleigh = self
                .prog
                .arch()
                .translate()
                .as_sleigh()
                .expect("oracle engine is a Sleigh");
            sleigh.one_instruction(&mut emit, &addr)
        };
        match result {
            Ok(len) => {
                self.log.decoded_insts.insert(addr.get_offset());
                resp_string(&self.inst_doc(&addr, len, &emit))
            }
            Err(KunaError::Unimpl {
                instruction_length, ..
            }) => {
                let mut doc = Vec::new();
                {
                    let mut e = PackedEncode::new(&mut doc);
                    e.open_element(&ELEM_UNIMPL);
                    e.write_signed_integer(&ATTRIB_OFFSET, instruction_length as i64);
                    e.close_element(&ELEM_UNIMPL);
                }
                resp_string(&doc)
            }
            Err(_) => resp_empty(),
        }
    }

    // ------------------------------------------------------------------
    // Phase-3 answers: <doc><mapsym> / <hole> (the DecompileCallback shapes)
    // ------------------------------------------------------------------

    /// getMappedSymbols/getExternalRef: the Java `DecompileCallback.
    /// getMappedSymbols` dispatch over the oracle's committed program facts —
    /// a `<function>` answer at a function entry, a `<symbol>` answer inside a
    /// committed data symbol, else a one-byte `<hole>` whose mutability comes
    /// from the section flags (exactly the facts the CLI path consumes).
    fn answer_mapped_symbols(&mut self, dec: &mut PackedDecode) -> Vec<u8> {
        let addr = Address::decode(dec).expect("getMappedSymbols <addr>");
        let offset = addr.get_offset();
        if self.prog.is_import_slot(offset) {
            if let Some(name) = self.code_label(offset) {
                return resp_string(&self.extern_ref_doc(&addr, &name));
            }
        }
        if let Some((start, (name, char_size, len))) = self
            .string_symbols
            .range(..=offset)
            .next_back()
            .map(|(s, v)| (*s, v.clone()))
        {
            if offset < start.wrapping_add(len as u64) {
                let sym_addr = Address::new(
                    Rc::clone(addr.get_space().expect("ram address has a space")),
                    start,
                );
                return resp_string(&self.string_doc(&sym_addr, &name, char_size, len));
            }
        }
        if let Some(name) = self.code_label(offset) {
            let noreturn = self
                .prog
                .arch()
                .symboltab
                .function_is_no_return_across_scopes(&addr)
                || self.noreturn_overrides.contains(&offset);
            let pieces = self.callee_pieces.get(&offset).cloned();
            let scope = self.namespace_id(&addr);
            return resp_string(&self.function_doc(&addr, &name, noreturn, pieces.as_ref(), 1, scope));
        }
        if let Some((start, (name, size))) = self
            .data_symbols
            .range(..=offset)
            .next_back()
            .map(|(s, v)| (*s, v.clone()))
        {
            if offset < start.wrapping_add(size as u64) {
                let sym_addr = Address::new(
                    Rc::clone(addr.get_space().expect("ram address has a space")),
                    start,
                );
                return resp_string(&self.symbol_doc(&sym_addr, &name, size as i32));
            }
        }
        resp_string(&self.hole_doc(&addr))
    }

    /// getExternalRef (Java `DecompileCallback.getExternalRef`): the function an
    /// import slot resolves to, served AT the slot with Java's two-byte
    /// `HighFunctionSymbol` mapping.  Empty when nothing is known there.
    fn answer_external_ref(&mut self, dec: &mut PackedDecode) -> Vec<u8> {
        let addr = Address::decode(dec).expect("getExternalRef <addr>");
        let offset = addr.get_offset();
        let Some(name) = self.code_label(offset) else {
            return resp_empty();
        };
        let noreturn = self
            .prog
            .arch()
            .symboltab
            .function_is_no_return_across_scopes(&addr)
            || self.noreturn_overrides.contains(&offset);
        let pieces = self.callee_pieces.get(&offset).cloned();
        let scope = self.namespace_id(&addr);
        resp_string(&self.function_doc(&addr, &name, noreturn, pieces.as_ref(), 2, scope))
    }

    /// The host namespace id of the function at `addr` (0 = global), read off
    /// its `::`-qualified name; every enclosing namespace gets an id too, so
    /// getNamespacePath can answer for any of them.
    fn namespace_id(&mut self, addr: &Address) -> u64 {
        let Some(qualified) =
            self.prog.arch().symboltab.function_display_name_across_scopes(addr)
        else {
            return 0;
        };
        let mut path: Vec<String> = qualified.split("::").map(str::to_string).collect();
        path.pop();
        let mut id = 0;
        for depth in 1..=path.len() {
            let prefix = path[..depth].to_vec();
            id = match self.namespaces.iter().find(|(_, p)| **p == prefix) {
                Some((&known, _)) => known,
                None => {
                    let fresh = 0x3_0000_0000 + self.namespaces.len() as u64 + 1;
                    self.namespaces.insert(fresh, prefix);
                    fresh
                }
            };
        }
        id
    }

    /// getNamespacePath (Java `HighFunction.encodeNamespace`): an empty `<val>`
    /// for the global scope, then one `<val id content>` per level.
    fn answer_namespace_path(&mut self, dec: &mut PackedDecode) -> Vec<u8> {
        let id = dec.read_unsigned_integer_id(&ATTRIB_ID).unwrap_or(0);
        let Some(path) = self.namespaces.get(&id).cloned() else {
            return resp_empty();
        };
        let mut doc = Vec::new();
        {
            let mut e = PackedEncode::new(&mut doc);
            e.open_element(&ELEM_PARENT);
            e.open_element(&kuna_base::marshal::ELEM_VAL);
            e.close_element(&kuna_base::marshal::ELEM_VAL);
            for depth in 1..=path.len() {
                let level = self
                    .namespaces
                    .iter()
                    .find(|(_, p)| p[..] == path[..depth])
                    .map(|(&k, _)| k)
                    .unwrap_or(0);
                e.open_element(&kuna_base::marshal::ELEM_VAL);
                e.write_unsigned_integer(&ATTRIB_ID, level);
                e.write_string(&kuna_base::marshal::ATTRIB_CONTENT, path[depth - 1].as_bytes());
                e.close_element(&kuna_base::marshal::ELEM_VAL);
            }
            e.close_element(&ELEM_PARENT);
        }
        resp_string(&doc)
    }

    /// An import slot as Java maps it (`encodeExternalRef` →
    /// `HighExternalSymbol`): `<externrefsymbol name="X_exref">` resolving to
    /// the slot itself, with ONE byte of storage.
    fn extern_ref_doc(&self, slot: &Address, name: &str) -> Vec<u8> {
        let mut doc = Vec::new();
        {
            let mut e = PackedEncode::new(&mut doc);
            e.open_element(&kuna_ghidra::ids::ELEM_DOC);
            e.write_unsigned_integer(&ATTRIB_ID, 0);
            e.open_element(&ELEM_MAPSYM);
            e.open_element(&ELEM_EXTERNREFSYMBOL);
            e.write_string(&ATTRIB_NAME, format!("{name}_exref").as_bytes());
            slot.encode(&mut e).expect("resolve addr encodes");
            e.close_element(&ELEM_EXTERNREFSYMBOL);
            slot.encode_sized(&mut e, 1).expect("mapping addr encodes");
            e.open_element(&ELEM_RANGELIST);
            e.close_element(&ELEM_RANGELIST);
            e.close_element(&ELEM_MAPSYM);
            e.close_element(&kuna_ghidra::ids::ELEM_DOC);
        }
        doc
    }

    /// `<doc id=0><mapsym><function …>…</function><addr/><rangelist/></mapsym></doc>`
    /// (Java `HighFunctionSymbol.encode` → `HighFunction.encode`); `map_size`
    /// is the symbol's storage size (1 at an entry, 2 for getExternalRef).
    fn function_doc(
        &self,
        entry: &Address,
        name: &str,
        noreturn: bool,
        pieces: Option<&PrototypePieces>,
        map_size: i32,
        scope: u64,
    ) -> Vec<u8> {
        let mut doc = Vec::new();
        {
            let mut e = PackedEncode::new(&mut doc);
            e.open_element(&kuna_ghidra::ids::ELEM_DOC);
            e.write_unsigned_integer(&ATTRIB_ID, scope);
            e.open_element(&ELEM_MAPSYM);
            e.open_element(&ELEM_FUNCTION);
            // A stable fake host-database id (never in the internal 0x40… range).
            e.write_unsigned_integer(&ATTRIB_ID, entry.get_offset() | 0x1_0000_0000);
            e.write_string(&ATTRIB_NAME, name.as_bytes());
            e.write_signed_integer(&ATTRIB_SIZE, map_size as i64);
            if noreturn {
                e.write_bool(&ATTRIB_NORETURN, true);
            }
            entry.encode(&mut e).expect("entry addr encodes");
            let locals = self
                .local_var_overrides
                .get(&entry.get_offset())
                .map(|v| v.as_slice())
                .unwrap_or(&[]);
            let extrapop = self.extrapop_overrides.get(&entry.get_offset()).copied();
            if pieces.is_some() || !locals.is_empty() || extrapop.is_some() {
                self.encode_localdb(&mut e, entry.get_offset(), name, pieces, locals);
            }
            let inject = self.call_fixup_overrides.get(&entry.get_offset()).map(String::as_str);
            if let Some(p) = pieces {
                self.encode_prototype(&mut e, entry.get_offset(), p, inject);
            } else if let Some(fixup) = inject {
                self.encode_fixup_prototype(&mut e, fixup);
            } else if let Some(extrapop) = extrapop {
                Self::encode_default_prototype(&mut e, extrapop);
            }
            e.close_element(&ELEM_FUNCTION);
            // The mapping SymbolEntry: <addr size/> + empty <rangelist/>.
            entry.encode_sized(&mut e, map_size).expect("mapping addr encodes");
            e.open_element(&ELEM_RANGELIST);
            e.close_element(&ELEM_RANGELIST);
            e.close_element(&ELEM_MAPSYM);
            e.close_element(&kuna_ghidra::ids::ELEM_DOC);
        }
        doc
    }

    /// `<localdb lock main><scope><parent id=0/><rangelist/><symbollist>` with
    /// one cat-0 `<mapsym><symbol>` per declared parameter (Java
    /// `LocalSymbolMap.encodeLocalDb`) plus one plain `<mapsym>` per
    /// host-committed local override ([`HostLocalVar`]).
    fn encode_localdb(
        &self,
        e: &mut PackedEncode,
        entry: u64,
        fname: &str,
        pieces: Option<&PrototypePieces>,
        locals: &[HostLocalVar],
    ) {
        let ram = self
            .manager
            .get_default_code_space()
            .expect("default code space")
            .clone();
        e.open_element(&ELEM_LOCALDB);
        e.write_bool(&ATTRIB_LOCK, false);
        e.write_space(&ATTRIB_MAIN, &ram);
        e.open_element(&ELEM_SCOPE);
        e.write_string(&ATTRIB_NAME, fname.as_bytes());
        e.open_element(&ELEM_PARENT);
        e.write_unsigned_integer(&ATTRIB_ID, 0);
        e.close_element(&ELEM_PARENT);
        e.open_element(&ELEM_RANGELIST);
        e.close_element(&ELEM_RANGELIST);
        e.open_element(&ELEM_SYMBOLLIST);
        for l in locals {
            let spc = self
                .manager
                .get_space_by_name(&l.space)
                .unwrap_or_else(|| panic!("override space {}", l.space))
                .clone();
            e.open_element(&ELEM_MAPSYM);
            if l.hash != 0 {
                e.write_string(&kuna_base::marshal::ATTRIB_TYPE, b"dynamic");
            }
            e.open_element(&ELEM_SYMBOL);
            // A stable fake host-database id (never internal-range).
            e.write_unsigned_integer(&ATTRIB_ID, l.offset | 0x2_0000_0000);
            e.write_string(&ATTRIB_NAME, l.name.as_bytes());
            e.write_bool(&ATTRIB_TYPELOCK, l.typelock);
            e.write_bool(&ATTRIB_NAMELOCK, true);
            e.write_signed_integer(&ATTRIB_CAT, -1);
            // A sized base type (metatype uint) — what grabFromFunction sends
            // for a typed DB local.
            e.open_element(&kuna_decomp::prettyprint::ids::ELEM_TYPE);
            e.write_string(&ATTRIB_NAME, b"");
            e.write_string(&kuna_base::marshal::ATTRIB_METATYPE, b"uint");
            e.write_signed_integer(&ATTRIB_SIZE, l.size);
            e.close_element(&kuna_decomp::prettyprint::ids::ELEM_TYPE);
            e.close_element(&ELEM_SYMBOL);
            // Storage entry: a DYNAMIC <hash val> or <addr space offset size/>,
            // then the uselimit.
            if l.hash != 0 {
                e.open_element(&ELEM_HASH);
                e.write_unsigned_integer(&ATTRIB_VAL, l.hash);
                e.close_element(&ELEM_HASH);
            } else {
                e.open_element(&kuna_base::address::ELEM_ADDR);
                spc.encode_attributes_sized(e, l.offset, l.size as i32)
                    .expect("override storage encodes");
                e.close_element(&kuna_base::address::ELEM_ADDR);
            }
            e.open_element(&ELEM_RANGELIST);
            if let Some(first) = l.first_use {
                e.open_element(&kuna_base::address::ELEM_RANGE);
                e.write_space(&kuna_base::marshal::ATTRIB_SPACE, &ram);
                e.write_unsigned_integer(&kuna_base::address::ATTRIB_FIRST, first);
                e.write_unsigned_integer(&kuna_base::address::ATTRIB_LAST, first);
                e.close_element(&kuna_base::address::ELEM_RANGE);
            }
            e.close_element(&ELEM_RANGELIST);
            e.close_element(&ELEM_MAPSYM);
        }
        let Some(pieces) = pieces else {
            e.close_element(&ELEM_SYMBOLLIST);
            e.close_element(&ELEM_SCOPE);
            e.close_element(&ELEM_LOCALDB);
            return;
        };
        let hidden = self.hidden_return_overrides.contains(&entry);
        let custom = self.custom_storage_overrides.contains(&entry);
        let total = pieces.intypes.len() + usize::from(hidden);
        for i in 0..total {
            let declared_index = i.checked_sub(usize::from(hidden));
            let ct = declared_index.map(|j| &pieces.intypes[j]);
            e.open_element(&ELEM_MAPSYM);
            e.open_element(&ELEM_SYMBOL);
            let pname = declared_index
                .and_then(|j| pieces.innames.get(j).cloned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| {
                    if declared_index.is_none() {
                        "__return_storage_ptr__".to_string()
                    } else {
                        format!("param_{}", i + 1)
                    }
                });
            e.write_string(&ATTRIB_NAME, pname.as_bytes());
            e.write_bool(&ATTRIB_TYPELOCK, true);
            e.write_bool(&ATTRIB_NAMELOCK, true);
            e.write_signed_integer(&ATTRIB_CAT, 0);
            e.write_unsigned_integer(&ATTRIB_INDEX, i as u64);
            if declared_index.is_none() {
                e.write_bool(&kuna_base::marshal::ATTRIB_HIDDENRETPARM, true);
                e.open_element(&ELEM_TYPE);
                e.write_string(&ATTRIB_NAME, b"");
                e.write_string(&ATTRIB_METATYPE, b"ptr");
                e.write_signed_integer(&ATTRIB_SIZE, 8);
                self.encode_wire_type(e, pieces.outtype.as_ref().expect("hidden return type"));
                e.close_element(&ELEM_TYPE);
            } else {
                self.encode_wire_type(e, ct.expect("declared parameter type"));
            }
            e.close_element(&ELEM_SYMBOL);
            if let Some(storage) = self
                .parameter_address_overrides
                .contains(&entry)
                .then(|| self.parameter_registers.get(i + usize::from(custom)))
                .flatten()
            {
                Address::new(
                    Rc::clone(storage.space.as_ref().expect("register space")),
                    storage.offset,
                )
                .encode_sized(e, storage.size as i32)
                .expect("parameter storage encodes");
            } else {
                e.open_element(&ELEM_HASH);
                e.write_unsigned_integer(&ATTRIB_VAL, 1);
                e.close_element(&ELEM_HASH);
            }
            e.open_element(&ELEM_RANGELIST);
            e.close_element(&ELEM_RANGELIST);
            e.close_element(&ELEM_MAPSYM);
        }
        e.close_element(&ELEM_SYMBOLLIST);
        e.close_element(&ELEM_SCOPE);
        e.close_element(&ELEM_LOCALDB);
    }

    /// `<prototype extrapop="unknown" model="default" …><returnsym>` (Java
    /// `FunctionPrototype.encodePrototype`, params via `<localdb>`).
    /// The prototype Java sends for an untyped function the Call-Fixup Installer
    /// tagged (`__chkstk`, `_guard_dispatch_icall_nop`): a locked `void`
    /// signature carrying the `<inject>`.
    fn encode_fixup_prototype(&self, e: &mut PackedEncode, fixup: &str) {
        e.open_element(&ELEM_PROTOTYPE);
        e.write_signed_integer(&ATTRIB_EXTRAPOP, 8);
        e.write_string(&ATTRIB_MODEL, b"__cdecl");
        e.write_bool(&ATTRIB_VOIDLOCK, true);
        e.open_element(&ELEM_RETURNSYM);
        e.write_bool(&ATTRIB_TYPELOCK, true);
        e.open_element(&kuna_base::address::ELEM_ADDR);
        e.close_element(&kuna_base::address::ELEM_ADDR);
        e.open_element(&ELEM_VOID);
        e.close_element(&ELEM_VOID);
        e.close_element(&ELEM_RETURNSYM);
        Self::encode_inject(e, fixup);
        e.close_element(&ELEM_PROTOTYPE);
    }

    /// The prototype Java sends for a `SourceType.DEFAULT` signature (calling
    /// convention `unknown`, no parameters, nothing locked) once analysis has
    /// recorded the function's purge.
    fn encode_default_prototype(e: &mut PackedEncode, extrapop: i64) {
        e.open_element(&ELEM_PROTOTYPE);
        e.write_signed_integer(&ATTRIB_EXTRAPOP, extrapop);
        e.write_string(&ATTRIB_MODEL, b"unknown");
        e.open_element(&ELEM_RETURNSYM);
        e.open_element(&kuna_base::address::ELEM_ADDR);
        e.close_element(&kuna_base::address::ELEM_ADDR);
        e.open_element(&ELEM_VOID);
        e.close_element(&ELEM_VOID);
        e.close_element(&ELEM_RETURNSYM);
        e.close_element(&ELEM_PROTOTYPE);
    }

    fn encode_inject(e: &mut PackedEncode, fixup: &str) {
        e.open_element(&kuna_decomp::pcodeinject::ELEM_INJECT);
        e.write_string(&kuna_base::marshal::ATTRIB_CONTENT, fixup.as_bytes());
        e.close_element(&kuna_decomp::pcodeinject::ELEM_INJECT);
    }

    fn encode_prototype(
        &self,
        e: &mut PackedEncode,
        entry: u64,
        pieces: &PrototypePieces,
        inject: Option<&str>,
    ) {
        e.open_element(&ELEM_PROTOTYPE);
        match self.extrapop_overrides.get(&entry) {
            Some(&extrapop) => e.write_signed_integer(&ATTRIB_EXTRAPOP, extrapop),
            None => e.write_string(&ATTRIB_EXTRAPOP, b"unknown"),
        }
        e.write_string(&ATTRIB_MODEL, b"default");
        if self.custom_storage_overrides.contains(&entry) {
            e.write_bool(&kuna_decomp::remote_provider::ATTRIB_CUSTOM, true);
        }
        if pieces.first_var_arg_slot >= 0 {
            e.write_bool(&ATTRIB_DOTDOTDOT, true);
        }
        if pieces.intypes.is_empty() {
            e.write_bool(&ATTRIB_VOIDLOCK, true);
        }
        e.open_element(&ELEM_RETURNSYM);
        e.write_bool(&ATTRIB_TYPELOCK, true);
        if self.custom_return_address_overrides.contains(&entry) {
            let storage = self.return_register.as_ref().expect("x86-64 return register");
            let size = pieces.outtype.as_ref().map(|ct| ct.get_size()).unwrap_or(1);
            Address::new(
                Rc::clone(storage.space.as_ref().expect("return register space")),
                storage.offset,
            )
            .encode_sized(e, size)
            .expect("custom return storage encodes");
        } else {
            e.open_element(&kuna_base::address::ELEM_ADDR);
            e.close_element(&kuna_base::address::ELEM_ADDR);
        }
        match &pieces.outtype {
            Some(ct) => self.encode_wire_type(e, ct),
            None => {
                e.open_element(&ELEM_VOID);
                e.close_element(&ELEM_VOID);
            }
        }
        e.close_element(&ELEM_RETURNSYM);
        if let Some(fixup) = inject {
            Self::encode_inject(e, fixup);
        }
        e.close_element(&ELEM_PROTOTYPE);
    }

    /// `<doc id=0><mapsym><symbol …><type…/></symbol><addr size/><rangelist/>`
    /// — a committed data symbol (Java `DecompileCallback.encodeData` /
    /// `HighCodeSymbol`).
    fn symbol_doc(&self, start: &Address, name: &str, size: i32) -> Vec<u8> {
        let mut doc = Vec::new();
        {
            let mut e = PackedEncode::new(&mut doc);
            e.open_element(&kuna_ghidra::ids::ELEM_DOC);
            e.write_unsigned_integer(&ATTRIB_ID, 0);
            e.open_element(&ELEM_MAPSYM);
            e.open_element(&ELEM_SYMBOL);
            e.write_unsigned_integer(&ATTRIB_ID, start.get_offset() | 0x2_0000_0000);
            e.write_string(&ATTRIB_NAME, name.as_bytes());
            e.write_bool(&ATTRIB_TYPELOCK, true);
            e.write_bool(&ATTRIB_NAMELOCK, true);
            if self.in_readonly(start.get_offset()) {
                e.write_bool(&ATTRIB_READONLY, true);
            }
            e.write_signed_integer(&ATTRIB_CAT, -1);
            // The committed data symbols carry no recovered type: undefinedN
            // (an unknown base of the symbol's byte size, the Ghidra shape).
            e.open_element(&ELEM_TYPE);
            e.write_string(&ATTRIB_NAME, b"");
            e.write_string(&ATTRIB_METATYPE, b"unknown");
            e.write_signed_integer(&ATTRIB_SIZE, size.clamp(1, 8) as i64);
            e.close_element(&ELEM_TYPE);
            e.close_element(&ELEM_SYMBOL);
            start
                .encode_sized(&mut e, size.max(1))
                .expect("data addr encodes");
            e.open_element(&ELEM_RANGELIST);
            e.close_element(&ELEM_RANGELIST);
            e.close_element(&ELEM_MAPSYM);
            e.close_element(&kuna_ghidra::ids::ELEM_DOC);
        }
        doc
    }

    /// A defined string as Java maps it (`DecompileCallback.encodeData` over
    /// Ghidra's string data): a read-only, type-locked `<symbol>` whose type is
    /// an array of the character type, mapped over the whole string.
    fn string_doc(&self, start: &Address, name: &str, char_size: i32, len: i64) -> Vec<u8> {
        let types = self.prog.arch().types();
        let elem = types.get_type_char(char_size).expect("character core type");
        let array = types
            .get_type_array((len / char_size as i64) as i32, elem)
            .expect("character array type");
        let mut doc = Vec::new();
        {
            let mut e = PackedEncode::new(&mut doc);
            e.open_element(&kuna_ghidra::ids::ELEM_DOC);
            e.write_unsigned_integer(&ATTRIB_ID, 0);
            e.open_element(&ELEM_MAPSYM);
            e.open_element(&ELEM_SYMBOL);
            e.write_string(&ATTRIB_NAME, name.as_bytes());
            e.write_bool(&ATTRIB_TYPELOCK, true);
            e.write_bool(&ATTRIB_NAMELOCK, true);
            e.write_bool(&ATTRIB_READONLY, true);
            e.write_signed_integer(&ATTRIB_CAT, -1);
            self.encode_wire_type(&mut e, &array);
            e.close_element(&ELEM_SYMBOL);
            start.encode_sized(&mut e, len as i32).expect("string addr encodes");
            e.open_element(&ELEM_RANGELIST);
            e.close_element(&ELEM_RANGELIST);
            e.close_element(&ELEM_MAPSYM);
            e.close_element(&kuna_ghidra::ids::ELEM_DOC);
        }
        doc
    }

    /// A one-byte `<hole [readonly] space first last/>` (Java
    /// `DecompileCallback.encodeHole`'s single-address arm).
    fn hole_doc(&self, addr: &Address) -> Vec<u8> {
        let mut doc = Vec::new();
        {
            let mut e = PackedEncode::new(&mut doc);
            e.open_element(&ELEM_HOLE);
            let spc = addr.get_space().expect("hole address has a space");
            // A register's address is in no memory block, whatever its offset.
            if spc.get_name() == "ram" && self.in_readonly(addr.get_offset()) {
                e.write_bool(&ATTRIB_READONLY, true);
            }
            e.write_space(&kuna_base::marshal::ATTRIB_SPACE, spc);
            e.write_unsigned_integer(&ATTRIB_FIRST, addr.get_offset());
            e.write_unsigned_integer(&ATTRIB_LAST, addr.get_offset());
            e.close_element(&ELEM_HOLE);
        }
        doc
    }

    fn in_readonly(&self, offset: u64) -> bool {
        self.readonly_ranges
            .iter()
            .any(|(first, last)| offset >= *first && offset <= *last)
    }

    /// Encode a data-type the way Java's `encodeTypeRef`/`encodeType` does:
    /// named types travel as `<typeref name id/>` (core types resolve locally
    /// on the kuna side — same hash ids — and unknown named types trigger a
    /// getDataType query answered by [`Self::answer_data_type`]); anonymous
    /// pointers/arrays inline recursively; everything else inlines as a base.
    fn encode_wire_type(&self, e: &mut PackedEncode, dt: &Rc<Datatype>) {
        use type_metatype::*;
        match dt.get_metatype() {
            TYPE_VOID => {
                e.open_element(&ELEM_VOID);
                e.close_element(&ELEM_VOID);
            }
            TYPE_PTR => {
                if let DatatypeKind::Pointer { ptrto, wordsize, .. } = &dt.kind {
                    e.open_element(&ELEM_TYPE);
                    e.write_string(&ATTRIB_NAME, b"");
                    e.write_string(&ATTRIB_METATYPE, b"ptr");
                    e.write_signed_integer(&ATTRIB_SIZE, dt.get_size() as i64);
                    if *wordsize != 1 {
                        e.write_unsigned_integer(
                            &kuna_base::marshal::ATTRIB_WORDSIZE,
                            *wordsize as u64,
                        );
                    }
                    self.encode_wire_type(e, ptrto);
                    e.close_element(&ELEM_TYPE);
                } else {
                    self.encode_base_inline(e, dt);
                }
            }
            TYPE_ARRAY => {
                if let DatatypeKind::Array { arrayof, arraysize } = &dt.kind {
                    e.open_element(&ELEM_TYPE);
                    e.write_string(&ATTRIB_NAME, b"");
                    e.write_string(&ATTRIB_METATYPE, b"array");
                    e.write_signed_integer(&ATTRIB_SIZE, dt.get_size() as i64);
                    e.write_signed_integer(
                        &kuna_decomp::dtype::ATTRIB_ARRAYSIZE,
                        *arraysize as i64,
                    );
                    self.encode_wire_type(e, arrayof);
                    e.close_element(&ELEM_TYPE);
                } else {
                    self.encode_base_inline(e, dt);
                }
            }
            _ if !dt.get_name().is_empty() && dt.get_id() != 0 => {
                e.open_element(&ELEM_TYPEREF);
                e.write_string(&ATTRIB_NAME, dt.get_name().as_bytes());
                e.write_unsigned_integer(&ATTRIB_ID, dt.get_id());
                e.close_element(&ELEM_TYPEREF);
            }
            _ => self.encode_base_inline(e, dt),
        }
    }

    /// An inline `<type>` for a base/unknown shape.
    fn encode_base_inline(&self, e: &mut PackedEncode, dt: &Rc<Datatype>) {
        let meta = kuna_decomp::dtype::metatype2string(dt.get_metatype())
            .unwrap_or_else(|_| "unknown".to_string());
        e.open_element(&ELEM_TYPE);
        e.write_string(&ATTRIB_NAME, dt.get_name().as_bytes());
        e.write_string(&ATTRIB_METATYPE, meta.as_bytes());
        e.write_signed_integer(&ATTRIB_SIZE, dt.get_size().max(1) as i64);
        if dt.get_id() != 0 && !dt.get_name().is_empty() {
            e.write_unsigned_integer(&ATTRIB_ID, dt.get_id());
        }
        e.close_element(&ELEM_TYPE);
    }

    /// getDataType: look the (name, id) up in the oracle's own factory and
    /// encode the full definition — the sim half of the
    /// `TypeFactoryGhidra::findById` miss path.
    fn answer_data_type(&mut self, dec: &mut PackedDecode) -> Vec<u8> {
        let name =
            String::from_utf8_lossy(&dec.read_string_id(&ATTRIB_NAME).expect("type name"))
                .into_owned();
        let _id = dec.read_signed_integer_id(&ATTRIB_ID).unwrap_or(0);
        if let Some(document) = self.type_overrides.get(&name) {
            return resp_string(document);
        }
        let found = self
            .prog
            .arch()
            .types()
            .find_by_name(&name)
            .ok()
            .flatten();
        match found {
            Some(dt) => {
                let mut doc = Vec::new();
                {
                    let mut e = PackedEncode::new(&mut doc);
                    self.encode_full_type(&mut e, &dt);
                }
                resp_string(&doc)
            }
            None => resp_empty(),
        }
    }

    /// A full (non-typeref) `<type>` definition for a getDataType answer:
    /// composites carry their fields; everything else the base shape.
    fn encode_full_type(&self, e: &mut PackedEncode, dt: &Rc<Datatype>) {
        use type_metatype::*;
        match (&dt.kind, dt.get_metatype()) {
            (DatatypeKind::Struct { field, .. }, TYPE_STRUCT)
            | (DatatypeKind::Union { field }, _) => {
                let meta = if dt.get_metatype() == TYPE_STRUCT {
                    "struct"
                } else {
                    "union"
                };
                e.open_element(&ELEM_TYPE);
                e.write_string(&ATTRIB_NAME, dt.get_name().as_bytes());
                e.write_unsigned_integer(&ATTRIB_ID, dt.get_id());
                e.write_string(&ATTRIB_METATYPE, meta.as_bytes());
                e.write_signed_integer(&ATTRIB_SIZE, dt.get_size() as i64);
                e.write_signed_integer(
                    &kuna_decomp::dtype::ATTRIB_ALIGNMENT,
                    dt.alignment.max(1) as i64,
                );
                for f in field {
                    e.open_element(&ELEM_FIELD);
                    e.write_string(&ATTRIB_NAME, f.name.as_bytes());
                    e.write_signed_integer(&ATTRIB_OFFSET, f.offset as i64);
                    e.write_signed_integer(&ATTRIB_ID, f.ident as i64);
                    self.encode_wire_type(e, &f.field_type);
                    e.close_element(&ELEM_FIELD);
                }
                e.close_element(&ELEM_TYPE);
            }
            _ => self.encode_base_inline(e, dt),
        }
    }

    /// getBytes: the oracle load image (the same bytes the CLI engine reads).
    fn answer_bytes(&mut self, dec: &mut PackedDecode) -> Vec<u8> {
        let (addr, size) = Address::decode_sized(dec).expect("getBytes carries a sized <addr>");
        match self.prog.read_bytes(addr.get_offset(), size as usize) {
            Some(bytes) => resp_bytes(&nibble_expand(&bytes)),
            None => resp_empty(), // DataUnavail — same signal the CLI loader raises
        }
    }

    /// getStringData: NUL-scan program bytes (the Java side would charset-decode;
    /// the vendored fixtures are ASCII/UTF-8) and frame with the biased
    /// 2-byte size header + truncation flag + nibble-doubled payload.
    fn answer_string_data(&mut self, dec: &mut PackedDecode) -> Vec<u8> {
        let max_bytes = dec
            .read_signed_integer_id(&ATTRIB_MAXSIZE)
            .expect("getStringData maxsize") as usize;
        let _type_name = dec.read_string_id(&ATTRIB_TYPE).expect("type name");
        let _type_id = dec.read_unsigned_integer_id(&ATTRIB_ID).expect("type id");
        let addr = Address::decode(dec).expect("getStringData <addr>");
        let mut collected: Vec<u8> = Vec::new();
        let mut truncated = true;
        for i in 0..max_bytes.max(1) as u64 {
            match self.prog.read_bytes(addr.get_offset() + i, 1) {
                Some(b) if b[0] != 0 => collected.push(b[0]),
                Some(_) => {
                    truncated = false;
                    break;
                }
                None => break, // ran off the image: serve what we have
            }
        }
        collected.push(0); // upstream ships the NUL terminator, doubled too
        let mut raw = Vec::new();
        raw.extend_from_slice(&string_data_size_header(collected.len() as u32));
        raw.push(u8::from(truncated));
        raw.extend_from_slice(&nibble_expand(&collected));
        resp_bytes(&raw)
    }
}

impl AnswerSource for SimOracle {
    fn respond(&mut self, doc: &[u8]) -> Vec<u8> {
        let manager = Rc::clone(&self.manager);
        let mut dec = PackedDecode::new(&manager);
        dec.ingest_stream(doc).expect("query doc ingests");
        let el = dec.open_element().expect("query has a command element");
        assert!(
            QUERY_COMMAND_IDS.contains(&el),
            "process issued a non-query element id {el} as a callback query"
        );
        *self.log.counts.entry(el).or_insert(0) += 1;

        if el == ELEM_COMMAND_GETUSEROPNAME.get_id() {
            let index = dec
                .read_signed_integer_id(&ATTRIB_INDEX)
                .expect("getUserOpName index");
            let name = usize::try_from(index)
                .ok()
                .and_then(|i| self.user_ops.get(i))
                .cloned()
                .unwrap_or_default();
            resp_string(name.as_bytes())
        } else if el == ELEM_COMMAND_GETREGISTER.get_id() {
            let name =
                String::from_utf8_lossy(&dec.read_string_id(&ATTRIB_NAME).expect("register name"))
                    .into_owned();
            let lookup = {
                let sleigh = self
                    .prog
                    .arch()
                    .translate()
                    .as_sleigh()
                    .expect("oracle engine is a Sleigh");
                RegisterLookup::get_register(sleigh, &name)
            };
            self.log.register_probes.push(name.clone());
            match lookup {
                Ok(v) => {
                    let spc = v.space.expect("register storage has a space");
                    let mut doc = Vec::new();
                    {
                        let mut e = PackedEncode::new(&mut doc);
                        Address::new(spc, v.offset)
                            .encode_sized(&mut e, v.size as i32)
                            .expect("register addr encodes");
                    }
                    resp_string(&doc)
                }
                // Java THROWS on an undefined name rather than answering an
                // empty response (DecompileCallback.java:756-762), and the
                // sim answering leniently is what hid GH-388.
                Err(_) => {
                    self.log.register_probe_failures.push(name.clone());
                    resp_exception(
                        "java.lang.RuntimeException",
                        &format!("No Register Defined: {name}"),
                    )
                }
            }
        } else if el == ELEM_COMMAND_GETREGISTERNAME.get_id() {
            let (addr, size) =
                Address::decode_sized(&mut dec).expect("getRegisterName sized <addr>");
            let name = {
                let sleigh = self
                    .prog
                    .arch()
                    .translate()
                    .as_sleigh()
                    .expect("oracle engine is a Sleigh");
                match addr.get_space() {
                    Some(spc) => sleigh.get_register_name(spc, addr.get_offset(), size),
                    None => String::new(),
                }
            };
            resp_string(name.as_bytes())
        } else if el == ELEM_COMMAND_GETPCODE.get_id() {
            self.answer_pcode(&mut dec)
        } else if el == ELEM_COMMAND_GETBYTES.get_id() {
            self.answer_bytes(&mut dec)
        } else if el == ELEM_COMMAND_GETCODELABEL.get_id() {
            let addr = Address::decode(&mut dec).expect("getCodeLabel <addr>");
            let label = self.code_label(addr.get_offset()).unwrap_or_default();
            resp_string(label.as_bytes())
        } else if el == ELEM_COMMAND_GETCOMMENTS.get_id() {
            // Always written, possibly empty (like Java).  A Phase-3 sim can
            // fill this from the analysis CommentFacts via the ported
            // CommentDatabaseInternal encode (p9_emit/comment.rs).
            let mut doc = Vec::new();
            {
                let mut e = PackedEncode::new(&mut doc);
                e.open_element(&ELEM_COMMENTDB);
                e.close_element(&ELEM_COMMENTDB);
            }
            resp_string(&doc)
        } else if el == ELEM_COMMAND_GETTRACKEDREGISTERS.get_id() {
            // Phase 3: the REAL tracked set for the address — the program
            // context's values (pspec defaults) plus any test-injected
            // `tracked_overrides` (a user 'Set Register Value'), exactly the
            // DecompileCallback shape (always written, possibly empty).
            let addr = Address::decode(&mut dec).expect("getTrackedRegisters <addr>");
            let mut set = kuna_sleigh::globalcontext::TrackedSet::new();
            self.prog
                .arch()
                .translate()
                .with_context_db_dyn(&mut |db| {
                    set = db.get_tracked_set(&addr).clone();
                });
            for over in &self.tracked_overrides {
                match set.iter_mut().find(|t| t.loc == over.loc) {
                    Some(t) => t.val = over.val,
                    None => set.push(over.clone()),
                }
            }
            let mut doc = Vec::new();
            {
                let mut e = PackedEncode::new(&mut doc);
                if set.is_empty() {
                    e.open_element(&ELEM_TRACKED_POINTSET);
                    e.close_element(&ELEM_TRACKED_POINTSET);
                } else {
                    kuna_sleigh::globalcontext::encode_tracked(&mut e, &addr, &set)
                        .expect("tracked set encodes");
                }
            }
            resp_string(&doc)
        } else if el == ELEM_COMMAND_GETSTRINGDATA.get_id() {
            self.answer_string_data(&mut dec)
        } else if el == ELEM_COMMAND_ISNAMEUSED.get_id() {
            resp_string(b"f")
        } else if el == ELEM_COMMAND_GETMAPPEDSYMBOLS.get_id() {
            // Phase 3: real `<doc><mapsym>` / `<hole>` answers from the
            // oracle's committed program facts (functions + locked prototypes
            // + noreturn, data symbols, section mutability) — the DecompileCallback
            // role.  `label_overrides` rides through `code_label`, which is what
            // the flushNative cache-clearing test flips.
            self.answer_mapped_symbols(&mut dec)
        } else if el == ELEM_COMMAND_GETEXTERNALREF.get_id() {
            self.answer_external_ref(&mut dec)
        } else if el == ELEM_COMMAND_GETDATATYPE.get_id() {
            // Phase 3: the TypeFactoryGhidra findById miss path — answer the
            // full definition from the oracle's own factory.
            self.answer_data_type(&mut dec)
        } else if el == ELEM_COMMAND_GETNAMESPACEPATH.get_id() {
            self.answer_namespace_path(&mut dec)
        } else if el == ELEM_COMMAND_GETCPOOLREF.get_id() {
            // Constant-pool records are not modeled — empty is the lenient
            // "not found" answer.
            resp_empty()
        } else if el == ELEM_COMMAND_GETCALLOTHERFIXUP.get_id()
            || el == ELEM_COMMAND_GETCALLFIXUP.get_id()
        {
            self.answer_inject(el, &mut dec)
        } else {
            // getCallMechanism (242) / getPcodeExecutable (252): neither is
            // reachable from the live engine, so empty stays the answer.
            resp_empty()
        }
    }
}

/// Decode the `<context>` element of a getPcodeInject query — the mirror of
/// `InjectContextGhidra::encode` and of Java's `InjectContext.decode`:
/// baseaddr, calladdr, then the optional sized operand lists.  `nextaddr` is
/// not on the wire; the caller re-derives it.
fn decode_inject_context(dec: &mut PackedDecode) -> InjectContext {
    let cel = dec.open_element_id(&ELEM_CONTEXT).expect("<context>");
    let baseaddr = Address::decode(dec).expect("context baseaddr");
    let calladdr = Address::decode(dec).expect("context calladdr");
    let mut ctx = InjectContext {
        baseaddr: Some(baseaddr),
        nextaddr: None,
        calladdr: calladdr.get_space().map(|_| calladdr.clone()),
        inputlist: Vec::new(),
        output: Vec::new(),
    };
    loop {
        let sub = dec.peek_element().expect("context child peek");
        let is_out = sub == kuna_base::marshal::ELEM_OUTPUT.get_id();
        if !is_out && sub != kuna_base::marshal::ELEM_INPUT.get_id() {
            break;
        }
        let opened = dec.open_element().expect("context operand list");
        while dec.peek_element().expect("operand peek") != 0 {
            let (a, sz) = Address::decode_sized(dec).expect("context <addr>");
            let vn = VarnodeData {
                space: a.get_space().cloned(),
                offset: a.get_offset(),
                size: sz as u32,
            };
            if is_out {
                ctx.output.push(vn);
            } else {
                ctx.inputlist.push(vn);
            }
        }
        dec.close_element(opened).expect("close operand list");
    }
    dec.close_element(cel).expect("close <context>");
    ctx
}

/// Encode one recorded varnode as a sized `<addr>` (the wire varnode form).
fn encode_varnode(e: &mut PackedEncode, v: &VarnodeData) {
    let spc = v.space.as_ref().expect("recorded varnode has a space");
    Address::new(Rc::clone(spc), v.offset)
        .encode_sized(e, v.size as i32)
        .expect("varnode encodes");
}

/// Generate the registerProgram tspec from the oracle Sleigh's space manager —
/// the `SleighLanguage.encodeTranslator` shape (`<sleigh>` → `<spaces>` →
/// one `<space|space_unique|space_other>` per language space).
///
/// The emitted `index` attributes are the oracle manager's REAL indices, so
/// the process's tspec-derived manager assigns identical numbers (sparse
/// `insert_space`); the engine-created special spaces (fspec/iop/join/stack)
/// are appended by `Architecture` init in the same order on both sides.
pub fn generate_tspec(manager: &AddrSpaceManager, big_endian: bool, unique_base: u64) -> Vec<u8> {
    let default_name = manager
        .get_default_code_space()
        .expect("default code space")
        .get_name()
        .to_string();
    let mut spaces = String::new();
    for i in 0..manager.num_spaces() {
        let Some(spc) = manager.get_space(i) else {
            continue;
        };
        let elem = match spc.get_type() {
            spacetype::IPTR_CONSTANT
            | spacetype::IPTR_FSPEC
            | spacetype::IPTR_IOP
            | spacetype::IPTR_JOIN
            | spacetype::IPTR_SPACEBASE => continue, // engine-created, never in a tspec
            spacetype::IPTR_INTERNAL => "space_unique",
            spacetype::IPTR_PROCESSOR if spc.get_name() == "OTHER" => "space_other",
            spacetype::IPTR_PROCESSOR if spc.is_overlay() => continue,
            spacetype::IPTR_PROCESSOR => "space",
        };
        spaces.push_str(&format!(
            "<{elem} name=\"{}\" index=\"{}\" size=\"{}\" bigendian=\"{}\" delay=\"{}\" physical=\"{}\"",
            spc.get_name(),
            spc.get_index(),
            spc.get_addr_size(),
            spc.is_big_endian(),
            spc.get_delay(),
            spc.has_physical(),
        ));
        if spc.get_word_size() != 1 {
            spaces.push_str(&format!(" wordsize=\"{}\"", spc.get_word_size()));
        }
        spaces.push_str("/>");
    }
    format!(
        "<sleigh bigendian=\"{big_endian}\" uniqbase=\"0x{unique_base:x}\">\
         <spaces defaultspace=\"{default_name}\">{spaces}</spaces></sleigh>"
    )
    .into_bytes()
}

/// Apply the CLI options that take effect between loading and reading symbols.
fn apply_cli_default_options(prog: &mut ConsoleProgram, overrides: &[(&'static str, &'static str)]) {
    let options = std::iter::once(("listing", "on"))
        .chain(kuna_decomp::modes::loaded_program_overrides(overrides));
    for (name, value) in options {
        if KUNA_OPTION_NAMES.contains(&name) {
            prog.arch_mut()
                .set_kuna_option(name, value)
                .unwrap_or_else(|e| panic!("option {name}: {}", e.explain()));
            continue;
        }
        let id = prog.registry().find_element(name, 0);
        if id == 0 {
            continue; // a load-time env gate — inert for the in-process oracle
        }
        let db = OptionDatabase::new();
        db.set(prog.arch_mut(), id, value, "", "")
            .unwrap_or_else(|e| panic!("option {name}: {}", e.explain()));
    }
}

/// Decompile `name`@`addr` through the in-process CLI path — the SAME shared
/// per-function step the whole-binary surfaces run (`decompile_step::
/// decompile_one`, DIV-66), seeded exactly as `kuna_console::project` seeds it:
/// the DWARF stack locals and the flow facts on the architecture.
pub fn decompile_cli(prog: &mut ConsoleProgram, name: &str, addr: &Address) -> String {
    let mapped = prog.dwarf_locals_for(addr.get_offset());
    let fd = kuna_console::decompile_step::decompile_one(
        prog.arch_mut(),
        name,
        addr.clone(),
        0,
        &kuna_console::decompile_step::DecompileSeed::plain(&mapped, &[]),
        &[],
    )
    .result
    .unwrap_or_else(|e| panic!("CLI-path decompile of {name} failed: {}", e.explain()));
    print_c(prog.arch_mut(), &fd)
}
