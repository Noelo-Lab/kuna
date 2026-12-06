//! Port of `decompiler/cpp/ifacedecomp.{hh,cc}` (W9) — the decompiler-specific
//! console commands.
//!
//! This is the `IfaceDecompCommand` family: every command the interactive
//! `decomp_dbg` console and the XML datatest runner (`decomp_test_dbg`) drive
//! against the decompiler engine.  The framework they plug into
//! ([`IfaceStatus`], `IfaceCommand`, [`IfaceCommandAction`], the "base"
//! module commands `quit`/`echo`/`openfile`/...) is ported in `interface.rs`;
//! this module ports the `"decompile"`-module commands and the
//! `IfaceDecompCapability::registerCommands` registration
//! ([`register_decomp_commands`]), plus the console-driver
//! [`execute`]/[`mainloop`] dispatch.
//!
//! # Shape of the port
//!
//! In C++ each `Ifc*` command is a subclass of `IfaceDecompCommand`, holds a
//! back-pointer to the owning `IfaceStatus` (`status`) and to the shared
//! per-module data (`dcp`, an [`IfaceDecompData`]), set by `setData`, and
//! mutates them from a `void execute(istream&)`.  The kuna framework passes
//! `&mut IfaceStatus` to [`IfaceCommandAction::execute`] directly (no stored
//! back-pointer — see `interface.rs`), and the shared [`IfaceDecompData`] lives
//! in the [`IfaceStatus::get_data_mut`] datamap under the module name
//! `"decompile"`.  Each command therefore opens with [`dcp_mut`] to reach the
//! shared data, exactly mirroring `dcp->...` in C++.
//!
//! `module()` returns `"decompile"` for every command (C++
//! `IfaceDecompCommand::getModule`), and `create_data()` returns a fresh
//! [`IfaceDecompData`] (C++ `createData`).  Per `IfaceStatus::register_com`,
//! `create_data()` is invoked exactly once — on the first command registered
//! for the module — so the whole family shares one [`IfaceDecompData`], matching
//! C++ where `registerCom` creates the `IfaceData` only when the module is first
//! seen.
//!
//! # Exact console text
//!
//! The command **token sequences** (`registerCom(... ,"map","address")` etc.),
//! the prefix-expansion they feed, the per-command diagnostic strings
//! (`"No function selected"`, `"Decompiling <name>"`, `"Successfully ..."`,
//! ...), and the [`execute`] exception→prefix grammar (`"Command parsing error:
//! "`, `"Execution error: "`, ...) are byte-faithful to C++: they are what the
//! Python harness (`kuna/run_tests.py`) and the datatest `<stringmatch>`
//! assertions parse.
//!
//! # Documented losses (engine integration not yet exposed by W1–W8)
//!
//! The merged `rust-port` tree delivers the decompiler engine *internals* (lift,
//! flow, SSA, the universalAction pipeline, the print stack) as building blocks,
//! but the **`Architecture`-level integration layer** the engine-touching
//! commands invoke is not yet ported into the kuna-decomp public surface:
//!
//! - `parse_machaddr` / `parse_varnode` (the console address/varnode grammar,
//!   `pcodeparse.cc`), `parse_C` / `parse_type` / `parse_protopieces` (the
//!   C-declaration grammar, `grammar.cc`) — no ported entry points exist.
//! - `Architecture::print` (the owned `PrintLanguage`, used by `print C` /
//!   `docFunction` / `docAllGlobals`), `Architecture::types` (the `TypeFactory`
//!   accessor), `Architecture::loader` (the `LoadImage`), `Architecture::context`
//!   (the `ContextDatabase`) are not exposed as fields/accessors on the merged
//!   `Architecture`.
//! - `Architecture` does not yet implement `ArchOptionContext`, so even
//!   `OptionDatabase::set` cannot run against the real architecture.
//! - The full decompile drive (`allacts.getCurrent()->reset/perform`) and the
//!   loader-backed function load (`followFlow`) are not assembled at the
//!   `Architecture` level.
//!
//! Each command below ports faithfully every part that *is* expressible against
//! the merged API — the registration token set, the argument-parse order and
//! its `IfaceParseError`s, the `dcp->conf`/`dcp->fd` null guards and their
//! exact `IfaceExecutionError` text, and the success/echo text — and routes the
//! remaining engine call through [`engine_unavailable`], whose message names the
//! exact missing C++ entry point.  When the integration layer lands (a later
//! W-item that adds `print`/`types`/`loader`/`ArchOptionContext` to
//! `Architecture`), each `engine_unavailable` site is the single place to wire
//! the real call; the surrounding faithful structure does not change.

use crate::engine::{
    bootstrap_from_file, bootstrap_from_raw, ArmIsa, ConsoleProgram, UNBOUNDED_SIZE,
};
use crate::interface::{
    CommandStream, IfaceCommandAction, IfaceData, IfaceError, IfaceResult, IfaceStatus,
};
use kuna_base::types::{int4, uintb, uintm};
use kuna_decomp::decompile_drive::{
    build_and_follow_flow_with_override, build_and_follow_flow_within_budget, print_c,
    print_c_types,
};
use kuna_decomp::funcdata::Funcdata;
use kuna_decomp::options::OptionDatabase;

/// The module name every decompiler command shares (C++
/// `IfaceDecompCommand::getModule() { return "decompile"; }`).
pub const DECOMPILE_MODULE: &str = "decompile";

// ---------------------------------------------------------------------------
// IfaceDecompData — the shared "decompile" module data (ifacedecomp.hh:44).
// ---------------------------------------------------------------------------

/// C++ `IfaceDecompData` (`ifacedecomp.hh:44`): the data shared by every
/// decompiler command.
///
/// The C++ object also carries a `CallGraph *cgraph` and a
/// `FunctionTestCollection *testCollection`; the call-graph (`callgraph.cc`) and
/// the datatest collection (`testfunction.cc`) are their own W9 items, so those
/// slots are represented here as `bool` "is-allocated" markers — enough to
/// reproduce the null-guard diagnostics (`"No callgraph present"`,
/// `"Callgraph has not been built"`) the commands emit — and wired to the real
/// objects when those items land.
#[derive(Default)]
pub struct IfaceDecompData {
    /// C++ `Funcdata *fd`: the function currently active in the console.
    pub fd: Option<Funcdata>,
    /// C++ `Architecture *conf`: the architecture/program active in the console.
    ///
    /// In the Rust port the leaf [`ConsoleProgram`] owns the `XmlArchitecture`
    /// engine stack (the C++ `XmlArchitecture : Architecture` leaf), reachable via
    /// [`ConsoleProgram::arch_mut`].
    pub conf: Option<ConsoleProgram>,
    /// The SLEIGH spec search roots (C++ `SleighArchitecture::specpaths`, a
    /// process global).  Set by the binary at startup from `-s`/`SLEIGHHOME`; read
    /// by `load file` to resolve the architecture.
    pub spec_roots: Vec<String>,
    /// C++ `CallGraph *cgraph`: present once `callgraph build`/`load` has run.
    /// (The real `CallGraph` is a separate W9 item; this marks allocation so the
    /// `"No callgraph present"` guard is faithful.)
    pub cgraph_allocated: bool,
    /// C++ `FunctionTestCollection *testCollection`: present once `load test
    /// file` has run.  (The datatest runner is a separate W9 item.)
    pub test_collection_present: bool,
    /// Prototypes parsed by `parse line extern ...` (`parse_C`'s `setPrototype`
    /// branch) keyed by function name.
    ///
    /// C++ `Architecture::setPrototype` finds the existing function symbol and
    /// locks the prototype onto its `Funcdata` immediately.  In the kuna console
    /// boundary the `Funcdata` (`dcp.fd`) is built later by `load function`/`load addr`
    /// (`build_and_follow_flow` makes a fresh one), so the pieces are stashed here
    /// when the named function symbol exists and applied at load time.
    /// // STUB(W4 queryFunction/FuncProto restore)
    pub pending_prototypes:
        std::collections::BTreeMap<String, kuna_decomp::fspec::PrototypePieces>,
    /// Resolved prototype targets keep their entry identity across IR rebuilds.
    pub pending_prototype_entries:
        std::collections::BTreeMap<kuna_base::address::Address, kuna_decomp::fspec::PrototypePieces>,
    /// Flow overrides installed by `override flow <addr> <type>`, keyed by
    /// function name.  C++ keeps these on `dcp->fd->getOverride()` (the Funcdata
    /// is reused); the kuna console rebuilds the IR on `load`/`decompile`, so the
    /// `(address, flow_type)` facts are stashed here and re-seeded onto the fresh
    /// Funcdata's `localoverride` at flow time (the `pending_prototypes`
    /// precedent).
    pub pending_flow_overrides:
        std::collections::BTreeMap<String, Vec<(kuna_base::address::Address, kuna_base::types::uint4)>>,
    /// The `override indirect <callsite> <callee>` commands given, keyed by
    /// function name, as `(call site, callee as typed)`: what a refusal after
    /// the decompile is reported against. The facts themselves are parked on
    /// the architecture.
    pub pending_callee_overrides:
        std::collections::BTreeMap<String, Vec<(kuna_base::address::Address, String)>>,
    /// Prototype overrides installed by `override prototype <addr> <decl>`, keyed
    /// by function name.  C++ keeps these on `dcp->fd->getOverride()` (the Funcdata
    /// is reused); the kuna console rebuilds the IR on `decompile`, so the
    /// `(callpoint, pieces)` facts are stashed here and re-seeded onto the fresh
    /// Funcdata's `localoverride` at flow time (the `pending_flow_overrides`
    /// precedent) — `FlowInfo::build_call_specs` consumes them as
    /// `Override::applyPrototype` (`fspecs.copy(*proto)`).
    pub pending_proto_overrides: std::collections::BTreeMap<
        String,
        Vec<(kuna_base::address::Address, kuna_decomp::fspec::PrototypePieces)>,
    >,
    /// Parameter storage locks installed by `map param <i> <addr> <typedecl>`
    /// (`IfcMapParam`), keyed by function name.  C++ writes these straight onto
    /// the queried Funcdata's live `FuncProto` via `setParam`; the kuna console
    /// rebuilds the IR on `decompile`, so the `(index, name, pieces)` facts are
    /// stashed here and re-seeded onto the fresh Funcdata's prototype at decompile
    /// time (the `pending_prototypes` precedent).  The pieces already carry the
    /// `typelock|namelock` flags the directive set.
    pub pending_param_maps: std::collections::BTreeMap<
        String,
        Vec<(kuna_base::types::int4, String, kuna_decomp::fspec::ParameterPieces)>,
    >,
    /// Explicit stable local renames and retypes, keyed by the function's entry.
    pub local_edit_names: std::collections::BTreeMap<
        kuna_base::address::Address,
        kuna_decomp::kuna_stablenames::PriorNames,
    >,
    /// (kuna) What the last `load function` / `load addr` followed, so the very
    /// next `decompile` can adopt that IR instead of following the same flow a
    /// second time.  See [`PristineFlow`].
    pub pristine_flow: Option<PristineFlow>,
    /// (kuna decompile-all watchdog) The flow a `decompile` stopped at its
    /// budget or memory limit left out of the shell in `fd`, which
    /// [`Self::follow_stopped_flow`] follows for a command that reads the IR.
    pub stopped_flow: Option<PristineFlow>,
    /// (kuna) How many times a `decompile` adopted the loaded IR instead of
    /// re-following the flow.  Observability only -- nothing reads it to make a
    /// decision; it is what lets a test assert the fast path was actually taken
    /// rather than only that the output did not change.
    pub adopted_flows: u64,
    /// (kuna) The `rename`/`retype` lines applied since the last `decompile`,
    /// with the Symbol each touched and the type a `retype` gave.
    pub pending_local_checks: Vec<(String, kuna_decomp::database::SymbolId, Option<std::rc::Rc<kuna_decomp::dtype::Datatype>>)>,
    /// (kuna) What the last `decompile` must print for those lines, which the
    /// next `print C` checks (`assertions::check_printed`).
    pub printed_checks: Option<(Vec<String>, Vec<crate::assertions::Expected>)>,
    /// (kuna) The `force constant` requests applied since the last
    /// `decompile` (address, format, value), which that `decompile` checks.
    pub pending_format_checks: Vec<(kuna_base::address::Address, String, Option<u64>)>,
}

/// (kuna) The provenance stamp of the `Funcdata` currently in `dcp.fd`, recorded
/// by `load function` / `load addr` right after their flow follow.
///
/// C++ `IfcDecompile` re-runs the actions on the `Funcdata` `IfcFuncload` built
/// (`clearAnalysis` + `perform`), so upstream follows the flow ONCE.  The kuna
/// console rebuilds the IR instead, because the seeds a decompile is given --
/// `map addr` symbols and DWARF locals, `type varnode` usepoint symbols, `map
/// hash` dynamic symbols, a `parse line` prototype, `map param` storage locks,
/// `override prototype` facts -- are consumed AT FLOW TIME and `load function`
/// applies none of them.  So the rebuild is not gratuitous; it is what makes
/// those console facts take effect.
///
/// It is also pure waste whenever there are no such facts, which is every
/// `kuna decompile <bin> <fn>`: the lift, the block build and the per-jump-table
/// sub-decompilation all run twice.  This stamp is what lets `decompile` prove
/// the waste case: it records the identity the flow was followed under, and the
/// console command counter at that moment, so a `decompile` that runs as the
/// very next command with every seed still empty can adopt the IR verbatim.
///
/// The `command_seq` check is deliberately the whole invalidation story.  Any
/// command in between -- an `option` that changes a flow-time decision, a
/// `kassert`, a `map`/`override`/`parse`, another `load` -- advances the counter
/// and the stamp stops matching, so no command needs its own invalidation hook
/// and none can be forgotten.
pub struct PristineFlow {
    /// `IfaceStatus::command_seq` as of the `load` that followed this flow.
    pub command_seq: u64,
    /// The name the flow was followed under.
    pub name: String,
    /// The entry the flow was followed from.
    pub entry: kuna_base::address::Address,
    /// The declared byte extent the follow was bounded by (0 = unbounded).
    pub size: kuna_base::types::int4,
    /// The flow overrides seeded before the follow.
    pub flow_overrides: Vec<(kuna_base::address::Address, kuna_base::types::uint4)>,
}

impl IfaceData for IfaceDecompData {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl IfaceDecompData {
    /// C++ `IfaceDecompData::abortFunction(ostream &s)`.
    ///
    /// Called when a command throws a low-level engine error: clear any analysis
    /// on the current function, drop it, and warn.  Used by [`render_engine_error`]'s
    /// low-level / decoder paths.
    pub fn abort_function(&mut self, out: &mut String) {
        let name = match &self.fd {
            None => return,
            Some(fd) => fd.get_name().to_string(),
        };
        out.push_str("Unable to proceed with function: ");
        out.push_str(&name);
        out.push('\n');
        // C++ also calls conf->clearAnalysis(fd); that engine call is part of
        // the unported Architecture integration layer (see module docs).  The
        // observable console effect — the warning line and dropping `fd` — is
        // reproduced.
        self.fd = None;
    }

    /// C++ `IfaceDecompData::readSymbol(name,res)` (`ifacedecomp.cc`): resolve a
    /// symbol by name, starting in the current function's local scope (or the
    /// global scope when no function is selected).  Returns the matching symbol
    /// ids in that scope.
    ///
    /// The C++ `resolveScopeFromSymbolName` namespace walk handles `a::b` paths;
    /// the console corpus uses bare names, so the local (function) scope is
    /// queried directly with the name.  A namespaced name (containing `::`)
    /// reaches the unported namespace resolver and errs.
    pub fn read_symbol(
        &self,
        name: &str,
    ) -> Result<Vec<kuna_decomp::database::SymbolId>, IfaceError> {
        if name.contains("::") {
            return Err(IfaceError::parse(format!("Bad namespace for symbol: {name}")));
        }
        match &self.fd {
            Some(fd) => match fd.get_scope_local() {
                Some(lm) => Ok(lm.query_by_name(name)),
                None => Ok(Vec::new()),
            },
            None => Err(IfaceError::execution(
                "global symbol scope lookup not yet wired (no function selected)",
            )),
        }
    }

    /// The current function, for a command naming its local `name`: the
    /// namespace and no-function diagnostics [`Self::read_symbol`] gives.
    pub fn local_symbol_fd(&mut self, name: &str) -> Result<&mut Funcdata, IfaceError> {
        if name.contains("::") {
            return Err(IfaceError::parse(format!("Bad namespace for symbol: {name}")));
        }
        self.fd.as_mut().ok_or_else(|| {
            IfaceError::execution("global symbol scope lookup not yet wired (no function selected)")
        })
    }

    fn remember_local_edit(&mut self) {
        let Some(fd) = self.fd.as_ref() else { return };
        let names = kuna_decomp::kuna_stablenames::carry(fd);
        if names.renames.is_empty() && names.symbol_renames.is_empty() && names.retypes.is_empty() {
            self.local_edit_names.remove(fd.get_address());
        } else {
            self.local_edit_names.insert(fd.get_address().clone(), names);
        }
    }

    fn local_names_for_rebuild(&self) -> kuna_decomp::kuna_stablenames::PriorNames {
        let Some(fd) = self.fd.as_ref() else { return Default::default() };
        let names = kuna_decomp::kuna_stablenames::carry(fd);
        if names.is_empty() {
            self.local_edit_names.get(fd.get_address()).cloned().unwrap_or(names)
        } else {
            names
        }
    }

    fn select_loaded_function(&mut self, fd: Funcdata) {
        let entry = fd.get_address();
        if self.fd.as_ref().is_some_and(|current| current.get_address() == entry) {
            self.local_edit_names.remove(entry);
        }
        self.fd = Some(fd);
    }

    /// C++ `IfaceDecompData::clearArchitecture()`.
    ///
    /// Upstream keeps prototypes, overrides and storage locks on the
    /// Architecture's symbols, so deleting `conf` drops them; the console
    /// stashes they live in here are keyed by name or address and would
    /// otherwise land on whatever the next image has at that name or address.
    pub fn clear_architecture(&mut self) {
        self.conf = None;
        self.fd = None;
        self.pending_prototypes.clear();
        self.pending_prototype_entries.clear();
        self.pending_flow_overrides.clear();
        self.pending_callee_overrides.clear();
        self.pending_proto_overrides.clear();
        self.pending_param_maps.clear();
        self.local_edit_names.clear();
        self.pristine_flow = None;
        self.stopped_flow = None;
        self.pending_local_checks.clear();
        self.pending_format_checks.clear();
        self.printed_checks = None;
    }

    /// (kuna decompile-all watchdog) Follow the flow a budget-stopped
    /// `decompile` left out of the shell in `fd`, for a command that reads the
    /// IR (`print raw`, the `region` commands), which then prints what it did
    /// when the stop followed the flow again at once.
    pub fn follow_stopped_flow(&mut self) {
        let Some(recipe) = self.stopped_flow.take() else { return };
        let (Some(prog), Some(shell)) = (self.conf.as_mut(), self.fd.as_ref()) else { return };
        if shell.get_address() != &recipe.entry || !shell.obank().empty() {
            return;
        }
        let reason = shell.kuna_pipeline_failure().map(str::to_string);
        let followed = build_and_follow_flow_with_override(
            prog.arch_mut(),
            &recipe.name,
            recipe.entry,
            recipe.size,
            &recipe.flow_overrides,
        );
        if let Ok(mut fd) = followed {
            if let Some(reason) = reason {
                fd.set_kuna_pipeline_failure(&reason);
            }
            self.fd = Some(fd);
        }
    }
}

/// Reach the shared [`IfaceDecompData`] from a command (C++ commands read the
/// `dcp` member set by `setData`).
///
/// The module data is registered under [`DECOMPILE_MODULE`] and is always
/// present once any decompiler command has been registered, so a missing entry
/// is an internal wiring bug (never a user-reachable path) and is surfaced as a
/// base [`IfaceError`].
fn dcp_mut(status: &mut IfaceStatus) -> IfaceResult<&mut IfaceDecompData> {
    match status.get_data_mut(DECOMPILE_MODULE) {
        Some(d) => match d.as_any_mut().downcast_mut::<IfaceDecompData>() {
            Some(dcp) => Ok(dcp),
            None => Err(IfaceError::base("decompile module data has wrong type")),
        },
        None => Err(IfaceError::base("decompile module data not registered")),
    }
}

/// The error returned where a command's engine call depends on the unported
/// `Architecture` integration layer (see module docs).
///
/// `entry` names the exact missing C++ entry point so the gap is self-describing
/// in the console; it is an `IfaceExecutionError` (the kind a started-but-failed
/// command throws), which [`execute`] renders under the `"Execution error: "`
/// prefix.
fn engine_unavailable(entry: &str) -> IfaceError {
    IfaceError::execution(format!(
        "engine integration not yet ported: {entry} (Architecture print/types/loader/context \
         + parse_machaddr/parse_C grammars are a later W-item)"
    ))
}

/// C++ `parse_machaddr(istream &s,int4 &defaultsize,const TypeFactory &typegrp,
/// bool ignorecolon)` (`grammar.cc:3099-3178`): read a machine address from the
/// console stream against the program's engine spaces, returning the address and
/// the associated `defaultsize` (the size from an explicit `[space,off,size]`
/// specifier, else the standard size implied by the offset token).
///
/// The supported forms transcribe the C++ grammar: `[space,offset[,size]]`
/// (bracketed, explicit space + optional size), the shortcut form (a leading
/// space-shortcut char then an offset token, e.g. `r0x110320`), and the default
/// code-space form (a leading `0` consumes the default code space).  The join
/// `{...}` form errs (the join-space console syntax is unported).  `ignorecolon`
/// controls whether `:` is a separator in the offset token (false: included,
/// matching the C++ default).
pub(crate) fn parse_machaddr(
    prog: &ConsoleProgram,
    s: &mut CommandStream,
    ignorecolon: bool,
) -> Result<(kuna_base::address::Address, int4), String> {
    use kuna_base::address::Address;
    use std::rc::Rc;
    let manage = prog.arch().manage();
    let mut size: int4 = -1;

    s.skip_ws();
    let tok = s.peek();
    let (space, token) = if tok == Some(b'[') {
        // [space,offset[,size]]
        s.get(); // consume '['
        let base_tok = s.read_to_separator(); // scan base address token
        let b = manage
            .get_space_by_name(&base_tok)
            .ok_or_else(|| "Bad address base".to_string())?;
        s.skip_ws();
        if s.get() != Some(b',') {
            return Err("Missing ',' in address".to_string());
        }
        let offtok = s.read_to_separator(); // the offset portion
        s.skip_ws();
        let mut next = s.get();
        if next == Some(b',') {
            // Optional size specifier (user base, like the C++ `unsetf` then `>>`).
            size = s.read_int();
            s.skip_ws();
            next = s.get();
        }
        if next != Some(b']') {
            return Err("Missing ']' in address".to_string());
        }
        (Rc::clone(b), offtok)
    } else if tok == Some(b'{') {
        return Err("join-space address syntax not yet ported (parse_machaddr '{')".to_string());
    } else {
        // Shortcut or default-code-space form.
        let b = if tok == Some(b'0') {
            // A leading '0' selects the default code space; the whole token is the
            // offset (read below).
            Rc::clone(
                manage
                    .get_default_code_space()
                    .ok_or_else(|| "No default code space".to_string())?,
            )
        } else {
            // The first char is a space shortcut; consume it.
            let sc = s.get().ok_or_else(|| "Missing address".to_string())?;
            let b = manage
                .get_space_by_shortcut(sc)
                .ok_or_else(|| format!("Bad address: {}", sc as char))?;
            Rc::clone(b)
        };
        // Collect the offset token (alnum/_/+ and optionally ':').
        let mut token = String::new();
        loop {
            match s.peek() {
                Some(c)
                    if c.is_ascii_alphanumeric()
                        || c == b'_'
                        || c == b'+'
                        || (!ignorecolon && c == b':') =>
                {
                    token.push(c as char);
                    s.get();
                }
                _ => break,
            }
        }
        (b, token)
    };

    let mut res = Address::new(space, 0);
    let oversize = res
        .read(&token, manage)
        .map_err(|e| format!("Bad machine address: {}", e.explain()))?;
    let defaultsize = if size == -1 { oversize } else { size };
    Ok((res, defaultsize))
}

/// Parse a user code address. The address-space parser already scales target
/// units to bytes; raw ARM inputs additionally need their state bit removed.
fn parse_input_code_address(
    prog: &ConsoleProgram,
    s: &mut CommandStream,
) -> Result<(kuna_base::address::Address, int4), String> {
    let (address, size) = parse_machaddr(prog, s, false)?;
    Ok((prog.normalize_parsed_code_address(address), size))
}

/// C++ `parse_varnode(istream &s,int4 &size,Address &pc,uintm &uq,
/// const TypeFactory &typegrp)` (`grammar.cc:3055-3084`): scan a specific
/// varnode specifier — a storage address, then `(` [`i` | defining-pc] [`:`uniq]
/// `)`.  Returns `(loc, size, pc, uq)`; `pc` is invalid when `i` (an input) or
/// absent, and `uq` is `~0` when no `:uniq` is given.
fn parse_varnode(
    prog: &ConsoleProgram,
    s: &mut CommandStream,
) -> Result<(kuna_base::address::Address, int4, kuna_base::address::Address, uintm), String> {
    use kuna_base::address::Address;
    let (loc, size) = parse_machaddr(prog, s, false)?;
    s.skip_ws();
    if s.get() != Some(b'(') {
        return Err("Missing '('".to_string());
    }
    s.skip_ws();
    let mut pc = Address::new_invalid(); // pc starts out as invalid
    match s.peek() {
        Some(b'i') => {
            s.get(); // consume the 'i' (an input varnode)
        }
        Some(b':') => {} // no pc: fall through to the uniq scan
        Some(_) => {
            // C++ `pc = parse_machaddr(s,discard,typegrp,true)` (ignorecolon).
            let (a, _discard) = parse_machaddr(prog, s, true)?;
            pc = a;
        }
        None => {}
    }
    s.skip_ws();
    let uq: uintm = if s.peek() == Some(b':') {
        s.get(); // consume ':'
        s.skip_ws();
        // C++ `s >> hex >> uq`: extract the leading run of hex digits, stopping
        // at the first non-hex char (e.g. the closing `)`), so no whitespace is
        // required before `)`.
        let mut hex = String::new();
        while let Some(c) = s.peek() {
            if c.is_ascii_hexdigit() {
                hex.push(c as char);
                s.get();
            } else {
                break;
            }
        }
        uintm::from_str_radix(&hex, 16).map_err(|_| "Bad uniq sequence number".to_string())?
    } else {
        !0 // ~((uintm)0)
    };
    s.skip_ws();
    if s.get() != Some(b')') {
        return Err("Missing ')'".to_string());
    }
    Ok((loc, size, pc, uq))
}

/// C++ `IfaceDecompData::readVarnode` (`ifacedecomp.cc:1469-1517`): parse a
/// varnode specifier (via [`parse_varnode`]) and resolve it to a live Varnode in
/// the current function `fd`.
///
/// For a constant Varnode (its storage offset is the value) the p-code sequence
/// number must be present and identify the reading op; the constant input of
/// that op whose address matches `loc` is returned.  The input (`pc` invalid and
/// `uq == ~0`) and defined (`pc` and `uq` both present) arms use the
/// `findVarnodeInput`/`findVarnodeWritten` bank queries.  The mixed loc-scan arm
/// (exactly one of `pc`/`uq` given) needs the `beginLoc`/`endLoc` storage walk,
/// a bank-iterator surface not yet on this console boundary — it errs as documented.
/// `Ok(None)` means "the requested varnode does not exist" (the C++ throw).
fn read_varnode(
    fd: &Funcdata,
    loc: &kuna_base::address::Address,
    defsize: int4,
    pc: &kuna_base::address::Address,
    uq: uintm,
) -> Result<Option<kuna_decomp::context::VarnodeId>, String> {
    use kuna_base::address::SeqNum;
    use kuna_base::space::spacetype;
    let no_uq = uq == !0u32;
    let space = loc.get_space().ok_or_else(|| "Varnode has no space".to_string())?;
    if space.get_type() == spacetype::IPTR_CONSTANT {
        // For a constant the p-code op reading it must be fully specified.
        if pc.is_invalid() || no_uq {
            return Err("Missing p-code sequence number".to_string());
        }
        let seq = SeqNum::new(pc.clone(), uq);
        if let Some(op) = fd.obank().find_op(&seq) {
            let n = fd.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
            for i in 0..n {
                if let Some(tmpvn) = fd.obank().get(op).and_then(|o| o.get_in(i)) {
                    if fd.vbank().get(tmpvn).map(|v| v.get_addr() == loc).unwrap_or(false) {
                        return Ok(Some(tmpvn));
                    }
                }
            }
        }
        Ok(None)
    } else if pc.is_invalid() && no_uq {
        Ok(fd.find_varnode_input(defsize, loc))
    } else if !pc.is_invalid() && !no_uq {
        Ok(fd.find_varnode_written(defsize, loc, pc, Some(uq)))
    } else {
        // The residual `beginLoc(defsize,loc)`..`endLoc` storage walk
        // (exactly one of pc/uq given) — not on this boundary's bank surface.
        Err("kuna rust port: readVarnode loc-scan arm needs the beginLoc/endLoc bank iterator".to_string())
    }
}

/// C++ `s >> hex >> hash` (`IfcMaphash`/`IfcMapunionfacet`): extract one
/// hexadecimal `uint8` dynamic hash from the stream.  An optional `0x`/`0X`
/// prefix is honored (stream `hex` accepts either form); the digit run is the
/// next whitespace-delimited token.  Errs on an empty/unparseable token, matching
/// the C++ failed-extraction signal (the surrounding `execute` then aborts).
fn parse_hex_u64(s: &mut CommandStream) -> Result<u64, String> {
    let tok = s.read_token();
    let t = tok.trim();
    if t.is_empty() {
        return Err("Missing hash value".to_string());
    }
    let digits = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    u64::from_str_radix(digits, 16).map_err(|_| "Bad hash value".to_string())
}

/// The boolean property flags `volatile`/`readonly` paint over a range (C++
/// `Varnode::volatil` / `Varnode::readonly`).
mod property_flag {
    pub use kuna_decomp::varnode::varnode_flags::{readonly, volatil};
}

/// Parse an unsigned value with the user-selected base (C++ `s.unsetf(dec|hex|oct)`
/// then `s >> value`): a `0x`/`0X` prefix is hex, a leading `0` is octal,
/// otherwise decimal.  `None` on an empty/unparseable token (the C++ sentinel
/// `0xbadbeef` stays, signalling "missing value").
fn parse_userbase_u64(tok: &str) -> Option<u64> {
    let t = tok.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else if t.len() > 1 && t.starts_with('0') {
        u64::from_str_radix(&t[1..], 8).ok()
    } else {
        t.parse::<u64>().ok()
    }
}

/// 32-bit flavor of [`parse_userbase_u64`] (the `set context` value is a `uintm`).
fn parse_userbase_u32(tok: &str) -> Option<u32> {
    parse_userbase_u64(tok).and_then(|v| u32::try_from(v).ok())
}

/// Shared body of `IfcVolatile`/`IfcReadonly` (`ifacedecomp.cc:3006-3042`): parse
/// `<address+size>`, build the inclusive `Range` (open end `off+size`), OR the
/// property over it via `symboltab->setPropertyRange`, and echo the success line.
fn mark_property_range(
    status: &mut IfaceStatus,
    s: &mut CommandStream,
    flag: u32,
    success: &str,
) -> IfaceResult<()> {
    {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image present"));
        }
    }
    let dcp = dcp_mut(status)?;
    let prog = dcp.conf.as_mut().expect("conf checked non-None above");
    // C++ Address addr = parse_machaddr(s,size,*dcp->conf->types).
    let (addr, mut size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
    // (kuna) An explicit size may follow the address.  The C++ takes the size
    // only from the bracketed `[space,offset,size]` form, which forces a caller
    // that wants a sized range to also name the address space; `--assert
    // 'readonly 0x404028+8'` lowers to the default-code-space form and states
    // the size here instead.  Additive: the bracketed form has no trailing
    // token, so every existing spelling keeps the size it had.
    s.skip_ws();
    if !s.eof() {
        let tok = s.read_token();
        match parse_userbase_u64(&tok) {
            Some(v) if v >= 1 && v <= int4::MAX as u64 => size = v as int4,
            _ => return Err(IfaceError::parse(format!("Bad size: {tok}"))),
        }
    }
    if size == 0 {
        return Err(IfaceError::execution("Must specify a size"));
    }
    // C++ Range(space, off, off+(size-1)); setPropertyRange => paint [off, off+size).
    let space = addr
        .get_space()
        .cloned()
        .ok_or_else(|| IfaceError::execution("Invalid address space"))?;
    let off = addr.get_offset();
    let addr2 = kuna_base::address::Address::new(space, off.wrapping_add(size as u64));
    prog.arch_mut().symboltab.set_property_range(flag, &addr, &addr2);
    status.out(&format!("{success}\n"));
    Ok(())
}

/// Shared body of `IfcParseFile`/`IfcParseLine` (`ifacedecomp.cc:347,384`): run
/// `parse_C` against the program's [`Architecture`].  A `ParseError` is reported
/// as the C++ does — `"Error in C syntax: <explain>"` on the output stream, then
/// the `IfaceExecutionError("Bad C syntax")`.
fn run_parse_c(status: &mut IfaceStatus, content: &str) -> IfaceResult<()> {
    use std::cell::RefCell;
    // The factory + data-org from the program; the parse store-writes go through
    // the factory (interior mutability), so an immutable borrow of `prog` suffices.
    let (org, extern_pieces, parse_result) = {
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_ref().expect("conf checked non-None above");
        let arch = prog.arch();
        let (addr_size, word_size) = arch.data_org();
        let org = crate::grammar::DataOrg { addr_size, word_size };
        // setPrototype branch: stash the parsed pieces (applied below, against the
        // mutable `dcp`); the symbol existence check mirrors C++ queryFunction.
        let captured: RefCell<Option<(kuna_decomp::fspec::PrototypePieces, String)>> =
            RefCell::new(None);
        let models: Vec<String> = arch.proto_model_names().map(str::to_string).collect();
        let res = crate::grammar::parse_c(content, arch.types(), org, &models, |pieces, model| {
            // C++ Architecture::setPrototype resolves the function via queryFunction
            // (which lazily builds the Funcdata from the function symbol) and locks
            // the prototype.  In the kuna console boundary the named function may live
            // only in the binaryimage's symbol records (the readLoaderSymbols →
            // Scope::addFunction markup is a W4 stub, so it is not yet in the
            // symboltab), and `dcp.fd` is built later by `load function`.  So the
            // pieces are captured here and stashed (applied at load time) rather
            // than rejected — letting `parse line extern` take effect and the test
            // proceed to decompile.  // STUB(W4 queryFunction/FuncProto restore)
            *captured.borrow_mut() = Some((pieces, model.to_string()));
            Ok(())
        });
        (org, captured.into_inner(), res)
    };
    let _ = org; // org is consumed by parse_c; kept for symmetry with the C++ glb
    match parse_result {
        Ok(()) => {
            if let Some((mut pieces, model)) = extern_pieces {
                let dcp = dcp_mut(status)?;
                let prog = dcp.conf.as_mut()
                    .ok_or_else(|| IfaceError::execution("No load image present"))?;
                let target = crate::assertions::resolve_proto_target(prog, &pieces.name)
                    .map_err(IfaceError::execution)?;
                let model = crate::assertions::declared_model(prog, &model);
                crate::assertions::park_prototype(prog, &target, &mut pieces, model.as_ref());
                crate::kuna_callwide::target_declaration(prog, &target, &pieces, model,
                    kuna_decomp::kuna_callwide::DeclarationSource::Parsed);
                crate::kuna_qualifiedstorage::remember(
                    &mut dcp.pending_prototypes, &mut dcp.pending_prototype_entries,
                    &target, pieces,
                );
            }

            Ok(())
        }
        Err(e) => {
            status.out(&format!("Error in C syntax: {}\n", e.explain()));
            Err(IfaceError::execution("Bad C syntax"))
        }
    }
}

/// Split a `<func>::<operand>` console token into its two halves, or `None` when
/// the token carries no qualifier.  A C++ name is split at its LAST `::`, the
/// same reading `--assert` uses (`kuna_cli::assertdecl::split_qualifier`).
fn split_qualifier(tok: &str) -> Option<(String, String)> {
    match tok.rsplit_once("::") {
        Some((func, operand)) if !func.is_empty() && !operand.is_empty() => {
            Some((func.to_string(), operand.to_string()))
        }
        _ => None,
    }
}

/// The `<func>` a `map param` / `map return` operand names, without consuming
/// the stream.  `map param`'s first operand is a decimal index and `map
/// return`'s is a machine address, so neither can hold a `::` of its own.
fn peek_qualifier(s: &CommandStream) -> Option<String> {
    let text = s.rest();
    let first = text.split_whitespace().next()?;
    split_qualifier(first).map(|(func, _)| func)
}

/// Merge one declared input slot into the prototype pieces parked for `func`.
///
/// The pieces store is the only channel a callee's signature reaches a CALLER
/// through (`IfcDecompile` re-parks every entry onto its `FunctionSymbol`, where
/// `ActionDefaultParams` reads it), and it describes types — so the explicit
/// storage rides in `input_storage`, the input-side twin of what `map return`
/// already parks in `output_storage`.
///
/// Slots may be declared in any order; a slot no directive named yet is filled
/// with `undefined<addr_size>`, which is what the decompiler says about a value
/// it has not been told anything about.
fn bind_func_param(
    status: &mut IfaceStatus,
    func: &str,
    index: kuna_base::types::int4,
    piece: kuna_decomp::fspec::ParameterPieces,
    pname: &str,
) -> IfaceResult<()> {
    if index < 0 {
        return Err(IfaceError::parse("Parameter index must not be negative"));
    }
    let dcp = dcp_mut(status)?;
    let prog = dcp.conf.as_mut()
        .ok_or_else(|| IfaceError::execution("No load image present"))?;
    let (addr_size, _) = prog.arch().data_org();
    let filler = prog.arch().types()
        .get_base(addr_size, kuna_decomp::dtype::type_metatype::TYPE_UNKNOWN)
        .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
    crate::kuna_qualifiedstorage::update(prog, &mut dcp.pending_prototypes, &mut dcp.pending_prototype_entries, func, |entry| {
        let slot = index as usize;
        while entry.intypes.len() <= slot {
            entry.intypes.push(std::rc::Rc::clone(&filler));
        }
        while entry.innames.len() <= slot {
            entry.innames.push(String::new());
        }
        entry.intypes[slot] = piece.type_.clone().ok_or_else(|| {
            IfaceError::parse("A parameter declaration must name a data-type")
        })?;
        entry.innames[slot] = pname.to_string();
        entry.input_storage.retain(|(i, _)| *i != index);
        entry.input_storage.push((index, piece));
        Ok(())
    })
}

/// Park the locked return storage + type of `func` on its prototype pieces —
/// the cross-function arm of `map return`, and the `output_storage` half of what
/// [`bind_func_param`] does for inputs.
fn bind_func_return(
    status: &mut IfaceStatus,
    func: &str,
    piece: kuna_decomp::fspec::ParameterPieces,
) -> IfaceResult<()> {
    let dcp = dcp_mut(status)?;
    let prog = dcp.conf.as_mut()
        .ok_or_else(|| IfaceError::execution("No load image present"))?;
    crate::kuna_qualifiedstorage::update(prog, &mut dcp.pending_prototypes, &mut dcp.pending_prototype_entries, func, |entry| {
        entry.output_storage = Some(piece);
        Ok(())
    })
}

/// Parse the `<storage> <C typedeclaration>` tail both `map param` and `map
/// return` end in, into a type-locked [`ParameterPieces`] plus the declared name.
fn parse_storage_and_type(
    status: &mut IfaceStatus,
    s: &mut CommandStream,
    flags: kuna_base::types::uint4,
) -> IfaceResult<(kuna_decomp::fspec::ParameterPieces, String)> {
    use kuna_decomp::fspec::ParameterPieces;
    let dcp = dcp_mut(status)?;
    let prog = dcp
        .conf
        .as_mut()
        .ok_or_else(|| IfaceError::execution("No load image present"))?;
    let (addr, _size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
    s.skip_ws();
    let (addr_size, word_size) = prog.arch().data_org();
    let org = crate::grammar::DataOrg { addr_size, word_size };
    let typetext = s.rest();
    let (ct, name) = crate::grammar::parse_type(&typetext, prog.arch().types(), org)
        .map_err(|e| IfaceError::parse(e.explain().to_string()))?;
    Ok((ParameterPieces { addr, type_: Some(ct), flags }, name))
}

/// (kuna) Bind a parsed C prototype to `func`, whatever name the declaration
/// carries — the console spelling of `--assert 'prototype <func> <decl>'`
/// (`map prototype`, registered in [`crate::kuna_console`]).
///
/// `parse line extern <decl>` keys the prototype by the DECLARATION's name, so a
/// declaration that renames the function ("this `sub_1400055e0` is really
/// `sha256`") parks a signature on a fresh unrelated symbol and leaves the
/// selected function with its recovered one.  Here `<func>` says which function
/// the signature describes, which is what the in-process surface
/// (`assertions::apply_prototype`) already did — the two surfaces disagreed
/// about the same directive (`docs/re-needs/text-output-silently-ignores.md`).
///
/// `<func>` is a name or an entry address
/// ([`crate::assertions::resolve_proto_target`]); the pieces are parked through
/// the shared [`crate::assertions::park_prototype`] so both surfaces bind the
/// same operand to the same function.
pub(crate) fn bind_prototype(
    status: &mut IfaceStatus,
    func: &str,
    decl: &str,
) -> IfaceResult<()> {
    use std::cell::RefCell;
    let decl = decl.trim();
    let text = if decl.ends_with(';') {
        format!("extern {decl}")
    } else {
        format!("extern {decl};")
    };
    let (parsed, captured) = {
        let dcp = dcp_mut(status)?;
        let prog = dcp
            .conf
            .as_ref()
            .ok_or_else(|| IfaceError::execution("No load image present"))?;
        let arch = prog.arch();
        let (addr_size, word_size) = arch.data_org();
        let org = crate::grammar::DataOrg { addr_size, word_size };
        let captured: RefCell<Option<(kuna_decomp::fspec::PrototypePieces, String)>> =
            RefCell::new(None);
        let models: Vec<String> = arch.proto_model_names().map(str::to_string).collect();
        let parsed = crate::grammar::parse_c(&text, arch.types(), org, &models, |pieces, model| {
            *captured.borrow_mut() = Some((pieces, model.to_string()));
            Ok(())
        });
        (parsed, captured.into_inner())
    };
    if let Err(e) = parsed {
        status.out(&format!("Error in C syntax: {}\n", e.explain()));
        return Err(IfaceError::execution("Bad C syntax"));
    }
    let (mut pieces, model) =
        captured.ok_or_else(|| IfaceError::execution("Not a function declaration"))?;
    let dcp = dcp_mut(status)?;
    let prog = dcp
        .conf
        .as_mut()
        .ok_or_else(|| IfaceError::execution("No load image present"))?;
    let target = crate::assertions::resolve_proto_target(prog, func)
        .map_err(IfaceError::execution)?;
    let model = crate::assertions::declared_model(prog, &model);
    crate::assertions::park_prototype(prog, &target, &mut pieces, model.as_ref());
    crate::kuna_callwide::target_declaration(prog, &target, &pieces, model, kuna_decomp::kuna_callwide::DeclarationSource::Parsed);
    prog.prototype_checks.bind(&target, crate::kuna_prototype_inputs::Source::Command(format!("map prototype {func} {decl}")));
    crate::kuna_qualifiedstorage::remember(&mut dcp.pending_prototypes, &mut dcp.pending_prototype_entries, &target, pieces);
    Ok(())
}

// ===========================================================================
// The "decompile" module commands.
//
// One unit struct per C++ `Ifc*` class.  Every `module()` is "decompile"; the
// first-registered command (`IfcComment`, see register_decomp_commands) carries
// the `create_data()` that builds the shared IfaceDecompData.
// ===========================================================================

/// Define a decompiler console command (ported from `ifacedecomp.cc`).
///
/// In C++ *every* `IfaceDecompCommand::createData()` can build the data, but
/// `registerCom` calls it only once (first module sighting).  We give the
/// builder to a single sentinel command type ([`IfcComment`], the first
/// registered) via the `with_data` arm, and the trait-default `create_data`
/// (`None`) to the rest; the observable result is identical — one
/// [`IfaceDecompData`] per module.
macro_rules! decomp_command {
    // Variant carrying the module-data constructor (the first-registered command).
    ($(#[$m:meta])* $name:ident, with_data, $exec:item) => {
        $(#[$m])*
        pub struct $name;
        impl IfaceCommandAction for $name {
            $exec
            fn module(&self) -> String {
                DECOMPILE_MODULE.to_string()
            }
            fn create_data(&self) -> Option<Box<dyn IfaceData>> {
                Some(Box::new(IfaceDecompData::default()))
            }
        }
    };
    // Plain variant (module data already created by the sentinel).
    ($(#[$m:meta])* $name:ident, $exec:item) => {
        $(#[$m])*
        pub struct $name;
        impl IfaceCommandAction for $name {
            $exec
            fn module(&self) -> String {
                DECOMPILE_MODULE.to_string()
            }
        }
    };
}

// --- Comments (ifacedecomp.cc:292) -----------------------------------------

decomp_command!(
    /// C++ `IfcComment` (`ifacedecomp.cc:292`): a comment line in a script
    /// (`//`/`#`/`%`) — does nothing.  Carries the shared module-data builder.
    IfcComment, with_data,
    fn execute(&self, _status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        // Do nothing
        Ok(())
    }
);

// --- option <name> [p1] [p2] [p3] (ifacedecomp.cc:304) ---------------------

decomp_command!(
    /// C++ `IfcOption`: adjust a decompiler option.
    ///
    /// The argument parse (option name required, up to three params, "Too many
    /// option parameters" on a fourth) is ported faithfully; the
    /// `OptionDatabase::set` call needs `Architecture: ArchOptionContext`, which
    /// the merged tree does not provide (see module docs).
    IfcOption,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        s.skip_ws();
        let optname = s.read_token();
        if dcp.conf.is_none() {
            s.skip_ws();
            let value = s.read_token();
            let Some(res) = kuna_decomp::kuna_dyldcache::set_option(&optname, &value) else {
                return Err(IfaceError::execution("No load image present"));
            };
            let res = res.map_err(|e| IfaceError::execution(e.explain().to_string()))?;
            status.out(&format!("{res}\n"));
            return Ok(());
        }
        s.skip_ws();
        if optname.is_empty() {
            return Err(IfaceError::parse("Missing option name"));
        }
        let (mut p1, mut p2, mut p3) = (String::new(), String::new(), String::new());
        if !s.eof() {
            p1 = s.read_token();
            s.skip_ws();
            if !s.eof() {
                p2 = s.read_token();
                s.skip_ws();
                if !s.eof() {
                    p3 = s.read_token();
                    s.skip_ws();
                    if !s.eof() {
                        return Err(IfaceError::parse("Too many option parameters"));
                    }
                }
            }
        }
        // kuna stage-model options (`KUNA_OPTION_NAMES`) are not in the upstream
        // `OptionDatabase` / `ElementId` registry; route them to
        // `Architecture::set_kuna_option`, which validates the value and writes
        // the live flag the consuming action/printer reads.  Upstream options
        // fall through to the byte-identical `OptionDatabase` path below.
        if kuna_decomp::options::KUNA_OPTION_NAMES.contains(&optname.as_str()) {
            let prog = dcp.conf.as_mut().expect("conf checked non-None above");
            let res = prog
                .arch_mut()
                .set_kuna_option(&optname, &p1)
                .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
            prog.callwide_changed();
            status.out(&format!("{res}\n"));
            return Ok(());
        }
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        let id = prog.registry().find_element(&optname, 0);
        if id == 0 {
            // C++ ElementId::find returns 0 for an unknown name; OptionDatabase::set
            // then throws "Unknown option" (a ParseError-class LowlevelError).
            return Err(IfaceError::execution("Unknown option"));
        }
        // C++ `dcp->conf->options->set(...)`.  The OptionDatabase is a stateless
        // registry of the same option set (`OptionDatabase::new` registers them
        // all); building it fresh avoids aliasing `conf`'s Architecture, which the
        // `set` call borrows mutably (the e2e gate uses the same shape).
        let options = OptionDatabase::new();
        let res = options
            .set(prog.arch_mut(), id, &p1, &p2, &p3)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        prog.callwide_changed();
        status.out(&format!("{res}\n"));
        Ok(())
    }
);

// --- parse file <filename> / parse line ... (ifacedecomp.cc:347, 384) ------

decomp_command!(
    /// C++ `IfcParseFile`: parse a file of C declarations.
    IfcParseFile,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        {
            let dcp = dcp_mut(status)?;
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("No load image present"));
            }
        }
        s.skip_ws();
        let filename = s.read_filename();
        if filename.is_empty() {
            return Err(IfaceError::parse("Missing filename"));
        }
        // C++ opens the file then parse_C(dcp->conf,fs).  "Unable to open file: "
        // on a failed open; "Error in C syntax: ..."/"Bad C syntax" on a parse
        // error.
        let content = std::fs::read_to_string(&filename)
            .map_err(|_| IfaceError::execution(format!("Unable to open file: {filename}")))?;
        run_parse_c(status, &content)
    }
);

decomp_command!(
    /// C++ `IfcParseLine`: parse a line of C syntax (`parse line ...`).
    IfcParseLine,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        {
            let dcp = dcp_mut(status)?;
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("No load image present"));
            }
        }
        s.skip_ws();
        if s.eof() {
            return Err(IfaceError::parse("No input"));
        }
        // The remainder of the command line is the C declaration to parse.
        let line = s.rest();
        run_parse_c(status, &line)
    }
);

// --- adjust vma <offset> (ifacedecomp.cc:409) ------------------------------

decomp_command!(
    /// C++ `IfcAdjustVma`: shift the load image base address.
    IfcAdjustVma,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image present"));
        }
        // C++ reads `adjust` with a user-specified base then loader->adjustVma.
        Err(engine_unavailable("LoadImage::adjustVma (Architecture::loader)"))
    }
);

// --- load function <name> / load addr <addr> [name] (ifacedecomp.cc:466,496)

decomp_command!(
    /// C++ `IfcLoadFile` (`consolemain.cc:46`): load an image file (`load file
    /// [<target>] <filename>`).
    ///
    /// The C++ console drives a real binary through BFD; the kuna Rust engine's
    /// only load-image backend is the XML `<binaryimage>` format (the BFD backend
    /// is a later port item).  So `load file <path>` accepts the corpus
    /// `<binaryimage>`/`<decompilertest>` XML the Python tools and datatests feed.
    /// The optional leading `<target>` (a BFD target) is parsed and ignored (the
    /// XML carries its own `arch` attribute).
    IfcLoadFile,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        // C++: s >> filename; if !eof { target=filename; s>>filename; }
        // `read_filename` so a quoted path survives its own spaces; unquoted
        // input still tokenizes on whitespace exactly as C++ does.
        let mut filename = s.read_filename();
        let mut target = String::new();
        s.skip_ws();
        if !s.eof() {
            // Two parameters: the first was the target, the second is the file.
            target = std::mem::take(&mut filename);
            filename = s.read_filename();
        }
        if filename.is_empty() {
            return Err(IfaceError::parse("Missing filename"));
        }
        {
            let dcp = dcp_mut(status)?;
            if dcp.conf.is_some() {
                return Err(IfaceError::execution("Load image already present"));
            }
        }
        // Read the spec roots off the shared data (set by the binary at startup).
        let spec_roots = {
            let dcp = dcp_mut(status)?;
            dcp.spec_roots.clone()
        };
        // capa->buildArchitecture + conf->init(store) (the bootstrap chain).
        match bootstrap_from_file(&filename, &target, &spec_roots) {
            Ok(prog) => {
                // *status->optr << filename << " successfully loaded: " << desc;
                let desc = prog.description().to_string();
                let dcp = dcp_mut(status)?;
                dcp.conf = Some(prog);
                status.out(&format!("{filename} successfully loaded: {desc}\n"));
                Ok(())
            }
            Err(e) => {
                // C++ on init failure: print the error + "Could not create
                // architecture", then leave conf null (NOT a thrown error).
                status.out(&format!("{}\n", e.explain()));
                status.out("Could not create architecture\n");
                Ok(())
            }
        }
    }
);

fn parse_raw_address(token: &str) -> Result<u64, IfaceError> {
    let token = token.trim();
    let digits = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
        .unwrap_or(token);
    u64::from_str_radix(digits, 16)
        .map_err(|_| IfaceError::parse(format!("Invalid raw address {token:?}")))
}

decomp_command!(
    /// Load a headerless image with explicit language, base, and entry seeds.
    /// The language may be quoted, since `x86:LE:16:Real Mode` has a space.
    IfcLoadRaw,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let target = s.read_filename();
        let base_token = s.read_token();
        let entries_token = s.read_token();
        let filename = s.read_filename();
        s.skip_ws();
        if target.is_empty()
            || base_token.is_empty()
            || entries_token.is_empty()
            || filename.is_empty()
        {
            return Err(IfaceError::parse(
                "usage: load raw <target> <base> <entry[,entry...]> <filename>",
            ));
        }
        if !s.eof() {
            return Err(IfaceError::parse("Unexpected argument after raw image filename"));
        }
        let base = parse_raw_address(&base_token)?;
        let entries = entries_token
            .split(',')
            .map(parse_raw_address)
            .collect::<Result<Vec<_>, _>>()?;
        let isa = std::env::var(crate::engine::ARM_ISA_ENV)
            .ok()
            .map(|value| ArmIsa::parse(&value))
            .transpose()
            .map_err(IfaceError::parse)?
            .flatten();
        {
            let dcp = dcp_mut(status)?;
            if dcp.conf.is_some() {
                return Err(IfaceError::execution("Load image already present"));
            }
        }
        let spec_roots = dcp_mut(status)?.spec_roots.clone();
        match bootstrap_from_raw(&filename, &target, base, &entries, isa, &spec_roots) {
            Ok(prog) => {
                let desc = prog.description().to_string();
                dcp_mut(status)?.conf = Some(prog);
                status.out(&format!("{filename} successfully loaded: {desc}\n"));
                Ok(())
            }
            Err(error) => {
                status.out(&format!("{}\n", error.explain()));
                status.out("Could not create architecture\n");
                Ok(())
            }
        }
    }
);

decomp_command!(
    /// C++ `IfcFuncload`: make a named function current (`load function
    /// <name>`), following its flow if it has code.
    IfcFuncload,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        // (kuna `symbolnamebound`) Canonicalize what the user typed to the
        // spelling the symbol table and the listing use, so a name the binary
        // spells past the scope bound both RESOLVES and renders as one name.
        // Idempotent, and a no-op for every real name.
        let funcname =
            kuna_decomp::kuna_symbolnamebound::bound_scope_path(&s.read_token(), "::").into_owned();
        let command_seq = status.command_seq;
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No image loaded"));
        }
        // The kuna path resolves the entry from the binaryimage's own symbol
        // records (the readLoaderSymbols hook), where C++ uses
        // resolveScopeFromSymbolName + queryFunction + followFlow.
        let mut flow_overrides =
            dcp.pending_flow_overrides.get(&funcname).cloned().unwrap_or_default();
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        // (kuna) Safety commit: if a session loads a function without an explicit
        // `read symbols`, commit the stashed analysis facts now (default gates;
        // no-op once committed). The CLI always emits `read symbols` first, where
        // the per-pass `--option` gates apply; this only covers a hand session.
        prog.commit_pending_analysis()
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        let selector = crate::engine::EntrySelector::parse(&funcname);
        crate::kuna_callwide::prepare(prog);
        let selected = prog
            .resolve_body_entry(&selector)
            .map_err(|error| IfaceError::execution(error.to_string()))?;
        let entry = selected.addr;
        if !prog.entry_bytes_mapped(&entry) {
            return Err(IfaceError::execution(
                if selected.provenance == crate::engine::EntryProvenance::UndefinedExternal {
                    "Selected entry is an undefined external symbol"
                } else {
                    "Selected entry has no mapped bytes"
                },
            ));
        }
        let resolved_name = if matches!(selector, crate::engine::EntrySelector::Name(_)) {
            funcname
        } else {
            selected.name
        };
        // (kuna, Ghidra-gap) Apply the analysis's `call error(nonzero,…)` no-return facts
        // as CALL_RETURN flow overrides — the SAME prune `decompile-all` does — so the
        // single-function console decompile does NOT overrun past a no-returning
        // `call error` into the following function. `error_noreturn_callsites` is empty
        // unless the Listing + `noreturn_error` are on (so a listing-less session is
        // unchanged). The whole binary's list is passed; only sites this function's flow
        // visits are applied.
        if let Some(space) = entry.get_space() {
            for &off in &prog.arch().error_noreturn_callsites {
                flow_overrides.push((
                    kuna_base::address::Address::new(std::rc::Rc::clone(space), off),
                    kuna_decomp::overrides::flow_type::CALL_RETURN,
                ));
            }
        }
        // Build the Funcdata + follow flow (C++ Funcdata + followFlow), seeding any
        // `override flow` facts stashed for this function before flow follows.
        // A `function bounds` declaration for this entry bounds the follow;
        // without one the extent is the natural (unbounded) one.
        let declared = prog.declared_extent(entry.get_offset());
        let entry_stamp = entry.clone();
        let fd = build_and_follow_flow_within_budget(
            prog.arch_mut(),
            &resolved_name,
            entry,
            declared,
            &flow_overrides,
        )
        .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        // (kuna) Stamp the follow so an immediately-following `decompile` can adopt
        // this IR rather than following the same flow again (see `PristineFlow`).
        dcp.stopped_flow = None;
        dcp.pristine_flow = Some(PristineFlow {
            command_seq,
            name: resolved_name,
            entry: entry_stamp,
            size: declared,
            flow_overrides,
        });
        dcp.select_loaded_function(fd);
        dcp.pending_local_checks.clear();
        dcp.pending_format_checks.clear();
        dcp.printed_checks = None;
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcAddrrangeLoad`: create a function at an address (`load addr
    /// <addr> [name]`).
    IfcAddrrangeLoad,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let command_seq = status.command_seq;
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No binary loaded"));
        }
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        // (kuna) Safety commit (see IfcFuncload): commit stashed analysis facts if
        // a session reaches `load addr` without an explicit `read symbols`.
        prog.commit_pending_analysis()
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        crate::kuna_callwide::prepare(prog);
        // C++ Address offset = parse_machaddr(s,size,*dcp->conf->types) — the full
        // console address grammar over the engine spaces.
        let (requested, parsed_size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        let in_default_space = requested
            .get_space()
            .zip(prog.arch().manage().get_default_code_space())
            .is_some_and(|(requested, default)| std::rc::Rc::ptr_eq(requested, default));
        let selected = if in_default_space {
            prog.resolve_body_entry(&crate::engine::EntrySelector::Numeric(requested.get_offset()))
        } else {
            prog.resolve_address(&requested)
        }
        .map_err(|error| IfaceError::execution(error.to_string()))?;
        let offset = selected.addr;
        if !prog.entry_bytes_mapped(&offset) {
            return Err(IfaceError::execution(
                if selected.provenance == crate::engine::EntryProvenance::UndefinedExternal {
                    "Selected entry is an undefined external symbol"
                } else {
                    "Selected entry has no mapped bytes"
                },
            ));
        }
        s.skip_ws();
        let name = s.read_token(); // optional
        // No explicit name: prefer the FunctionSymbol already installed here,
        // resolved across scopes so a demangled C++ entry reports its qualified
        // `Class::method` form.  Jumping straight to C++ `nameFunction` printed a
        // `sub_<addr>` header for `--addr` on an UNSTRIPPED binary where the by-name
        // path printed the real name (DIV-59); it stays the unknown-address fallback.
        let name = if !name.is_empty() {
            name
        } else {
            prog.arch()
                .symboltab
                .function_display_name_across_scopes(&offset)
                .unwrap_or_else(|| prog.arch().name_function(&offset))
        };
        // (kuna, Ghidra-gap) error(nonzero) no-return prune, mirroring decompile-all and
        // IfcFuncload: apply the analysis's `call error(nonzero,…)` facts as CALL_RETURN
        // flow overrides so `load addr` does NOT overrun past a no-returning `call error`
        // into the next function. Empty unless the Listing + noreturn_error are on.
        let mut flow_overrides: Vec<(kuna_base::address::Address, kuna_base::types::uint4)> =
            Vec::new();
        if let Some(space) = offset.get_space() {
            for &off in &prog.arch().error_noreturn_callsites {
                flow_overrides.push((
                    kuna_base::address::Address::new(std::rc::Rc::clone(space), off),
                    kuna_decomp::overrides::flow_type::CALL_RETURN,
                ));
            }
        }
        // The symbol-table addFunction is a later boundary; build the Funcdata
        // + follow flow directly (C++ addFunction + followFlow).
        // `load addr [ram,<start>,<size>]` states the extent inline (C++
        // `followFlow(offset, offset+size)`); an extent already declared for this
        // entry by `map function` applies when the command carries none.  The
        // parsed size is the address's own byte width when no `,<size>` was
        // given, so only a size that exceeds it is a real bound.
        let inline_size =
            if parsed_size > requested.get_addr_size() { parsed_size } else { UNBOUNDED_SIZE };
        let declared =
            if inline_size > 0 { inline_size } else { prog.declared_extent(offset.get_offset()) };
        if inline_size > 0 {
            prog.declare_extent(offset.get_offset(), inline_size);
            prog.callwide_unavailable("selected function inline extent is outside the complete inventory preflight");
        }
        let entry_stamp = offset.clone();
        let name_stamp = name.clone();
        let fd =
            build_and_follow_flow_within_budget(prog.arch_mut(), &name, offset, declared, &flow_overrides)
                .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        // (kuna) Same follow stamp as `load function` (see `PristineFlow`).
        dcp.stopped_flow = None;
        dcp.pristine_flow = Some(PristineFlow {
            command_seq,
            name: name_stamp,
            entry: entry_stamp,
            size: declared,
            flow_overrides,
        });
        dcp.select_loaded_function(fd);
        dcp.pending_local_checks.clear();
        dcp.pending_format_checks.clear();
        dcp.printed_checks = None;
        Ok(())
    }
);

// --- read symbols / clear architecture (ifacedecomp.cc:529, 518) -----------

decomp_command!(
    /// C++ `IfcReadSymbols`: read symbols from the load image. (kuna) Prints a
    /// `warning:` line for each configured `.fid` database the commit did not
    /// match against.
    IfcReadSymbols,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image present"));
        }
        // C++ `dcp->conf->readLoaderSymbols("::")`.  The kuna XML engine reads the
        // binaryimage's `<symbol>` records into the program's name→address table
        // at `load file` (the readLoaderSymbols hook runs eagerly there), so the
        // symbols are already available.
        //
        // (kuna) This is also the gated-commit point for the kuna_analysis passes:
        // `bootstrap_from_object` STASHES the per-pass facts at load (no longer
        // commits them eagerly) so they can be committed here, AFTER the per-pass
        // `--option <id> on|off` flags have been applied — the CLI `build_script`
        // emits the `option` lines BEFORE `read symbols`. A disabled pass's facts
        // are dropped; the default (all-on except addrtable) commit is identical to
        // the old eager behavior. A no-op on the XML datatest path (nothing
        // stashed), so the 675/158 parity oracles are structurally untouched.
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        prog.commit_pending_analysis()
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        let fid_warnings: Vec<String> =
            prog.fid_databases().iter().filter_map(|report| report.warning()).collect();
        for warning in fid_warnings {
            status.out(&format!("warning: {warning}\n"));
        }
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcCleararch`: clear the current architecture/program.
    IfcCleararch,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        dcp.clear_architecture();
        Ok(())
    }
);

// --- map ... (ifacedecomp.cc:550-799) --------------------------------------

decomp_command!(
    /// C++ `IfcMapaddress`: `map address <addr> <typedeclaration>`.
    /// `map address data [space,addr] <typedeclaration>` maps a processor global.
    IfcMapaddress,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        {
            let dcp = dcp_mut(status)?;
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("No load image present"));
            }
        }
        if s.skip_ws().peek() == Some(b'd') {
            let text = s.rest();
            if let Some(spec) = text.strip_prefix("data ") {
                let prog = dcp_mut(status)?.conf.as_mut().expect("conf checked above");
                let (space, addr, decl) = crate::assertsyntax::parse_data(spec).map_err(IfaceError::parse)?;
                return crate::assertions::apply_data(prog, space, addr, decl)
                    .map_err(IfaceError::execution);
            }
        }
        let fd_present = dcp_mut(status)?.fd.is_some();
        if fd_present {
            // C++ fd-local form (ifacedecomp.cc:561-563).
            use kuna_decomp::varnode::varnode_flags;
            let dcp = dcp_mut(status)?;
            let prog = dcp.conf.as_mut().expect("conf checked non-None above");
            let (addr, _size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
            s.skip_ws();
            let (addr_size, word_size) = prog.arch().data_org();
            let org = crate::grammar::DataOrg { addr_size, word_size };
            let typetext = s.rest();
            let (ct, name, volatile) =
                crate::grammar::parse_type_with_volatile(&typetext, prog.arch().types(), org)
                    .map_err(|e| IfaceError::parse(e.explain().to_string()))?;
            let invalid = kuna_base::address::Address::new_invalid();
            let fd = dcp.fd.as_mut().expect("fd checked Some above");
            let scope_local = fd.get_scope_local_mut().ok_or_else(|| {
                IfaceError::execution("Function has no local scope (no stack space)")
            })?;
            let sym = scope_local
                .add_symbol(&name, ct, &addr, &invalid)
                .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
            scope_local.set_attribute(
                sym,
                varnode_flags::namelock | varnode_flags::typelock
                    | if volatile { varnode_flags::volatil } else { 0 },
            );
            return Ok(());
        }
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        let (addr, _size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        s.skip_ws();
        // Parse the required type + name (C++ parse_type).
        let (addr_size, word_size) = prog.arch().data_org();
        let org = crate::grammar::DataOrg { addr_size, word_size };
        let typetext = s.rest();
        let (ct, name, volatile) =
            crate::grammar::parse_type_with_volatile(&typetext, prog.arch().types(), org)
                .map_err(|e| IfaceError::parse(e.explain().to_string()))?;
        // Global branch: build the flags, resolve/create the scope, add the mapped
        // symbol, set the locks, and (for a namespace scope) register its range.
        use kuna_decomp::varnode::varnode_flags;
        let inherit = prog.arch().symboltab.get_property(&addr);
        let flags = varnode_flags::namelock | varnode_flags::typelock | inherit
            | if volatile { varnode_flags::volatil } else { 0 };
        let size = ct.get_size();
        let num_spaces = prog.arch().manage().num_spaces() as int4;
        let arch = prog.arch_mut();
        let (scope, basename) = arch
            .symboltab
            .find_create_scope_from_symbol_name(&name, "::", None, num_spaces)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        let invalid = kuna_base::address::Address::new_invalid();
        let (sym, eref) = arch
            .symboltab
            .upsert_data_mapped(scope, &basename, ct, &addr, &invalid)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        arch.symboltab.set_attribute(sym, flags);
        if volatile && size > 0 {
            let last = &addr + size as i64;
            arch.symboltab.set_property_range(varnode_flags::volatil, &addr, &last);
        }
        // C++ ifacedecomp.cc:573-576: if this is a (global) namespace scope (it has
        // a parent), register the symbol's whole-map address range on that scope so
        // address->symbol resolution descends into the namespace.
        if arch.symboltab.scope_has_parent(scope) {
            let entry = arch.symboltab.entry(scope, eref);
            let spc = entry.addr.get_space().expect("mapped entry has a space").clone();
            let first = entry.get_first();
            let last = entry.get_last();
            arch.symboltab.add_range(scope, spc, first, last);
        }
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcMaphash`: `map hash <addr> <hash> <typedeclaration>`.
    IfcMaphash,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        // C++ ifacedecomp.cc:588-605.
        {
            let dcp = dcp_mut(status)?;
            if dcp.fd.is_none() {
                return Err(IfaceError::execution("No function loaded"));
            }
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("No load image present"));
            }
        }
        use kuna_decomp::varnode::varnode_flags;
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        let (addr, _size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        // C++ `s >> hex >> hash`: a hexadecimal dynamic-hash value.
        let hash = parse_hex_u64(s).map_err(IfaceError::parse)?;
        s.skip_ws();
        let (addr_size, word_size) = prog.arch().data_org();
        let org = crate::grammar::DataOrg { addr_size, word_size };
        let typetext = s.rest();
        let (ct, name) = crate::grammar::parse_type(&typetext, prog.arch().types(), org)
            .map_err(|e| IfaceError::parse(e.explain().to_string()))?;
        let fd = dcp.fd.as_mut().expect("fd checked Some above");
        let scope_local = fd.get_scope_local_mut().ok_or_else(|| {
            IfaceError::execution("Function has no local scope (no stack space)")
        })?;
        let sym = scope_local
            .add_dynamic_symbol(&name, ct, &addr, hash)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        scope_local.set_attribute(sym, varnode_flags::namelock | varnode_flags::typelock);
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcMapParam`: `map param <i> <addr> <typedeclaration>`
    /// (ifacedecomp.cc:613).  Lock the storage and data-type of the `i`-th input
    /// parameter on the current function's prototype.
    IfcMapParam,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        use kuna_decomp::fspec::{parameter_pieces_flags, ParameterPieces};
        // (kuna) `map param <func>::<i> <storage> <decl>` declares a slot of the
        // prototype of the function it NAMES, which need not be the one under
        // decompile.  Without it a caller has no way to say what a CALLEE takes,
        // and the qualifier the `--assert` grammar documents was dropped on the
        // way here, so the directive silently retyped the caller instead
        // (`docs/re-needs/qualified-parameter-assertions-modify.md`).
        if peek_qualifier(s).is_some() {
            let tok = s.read_token();
            let (func, index_tok) =
                split_qualifier(&tok).expect("peek_qualifier saw a qualifier");
            let index: kuna_base::types::int4 = index_tok.parse().map_err(|_| {
                IfaceError::parse("Parameter index must be a decimal number")
            })?;
            s.skip_ws();
            let flags = parameter_pieces_flags::TYPELOCK | parameter_pieces_flags::NAMELOCK;
            let (piece, pname) = parse_storage_and_type(status, s, flags)?;
            return bind_func_param(status, &func, index, piece, &pname);
        }
        if dcp_mut(status)?.fd.is_none() {
            return Err(IfaceError::execution("No function loaded"));
        }
        // C++ `s >> dec >> i`: the parameter position.
        let i = s.read_int();
        let dcp = dcp_mut(status)?;
        let prog = dcp
            .conf
            .as_mut()
            .ok_or_else(|| IfaceError::execution("No load image present"))?;
        // C++: piece.addr = parse_machaddr(s,size,*dcp->conf->types).
        let (addr, _size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        s.skip_ws();
        // C++: piece.type = parse_type(s,name,dcp->conf).
        let (addr_size, word_size) = prog.arch().data_org();
        let org = crate::grammar::DataOrg { addr_size, word_size };
        let typetext = s.rest();
        let (ct, name) = crate::grammar::parse_type(&typetext, prog.arch().types(), org)
            .map_err(|e| IfaceError::parse(e.explain().to_string()))?;
        // C++: piece.flags = ParameterPieces::typelock | ParameterPieces::namelock.
        let piece = ParameterPieces {
            addr,
            type_: Some(ct),
            flags: parameter_pieces_flags::TYPELOCK | parameter_pieces_flags::NAMELOCK,
        };
        // The C++ `FuncProto::store` is always present (set by `setScope` at
        // Funcdata construction); the merged-tree load path leaves it null, so
        // attach the stand-alone internal store before writing (as IfcMapReturn).
        let void_type = prog
            .arch()
            .types()
            .get_type_void()
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        // C++: dcp->fd->getFuncProto().setParam(i, name, piece).
        let fd = dcp.fd.as_mut().expect("fd checked Some above");
        fd.get_func_proto_mut().attach_internal_store(void_type);
        fd.get_func_proto_mut().set_param(i, &name, &piece);
        // Stash the lock keyed by function name so the `decompile` IR rebuild can
        // re-seed it on the fresh prototype (C++ keeps it on the reused Funcdata;
        // the kuna console discards `dcp.fd` on `decompile`).  Precedent:
        // `pending_prototypes` / `pending_flow_overrides`.
        let fname = fd.get_name().to_string();
        dcp.pending_param_maps
            .entry(fname)
            .or_default()
            .push((i, name, piece));
        prog.callwide_unavailable("selected function parameter storage is outside the full declaration ledger");
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcMapReturn`: `map return <addr> <typedeclaration>`
    /// (ifacedecomp.cc:635-648).  Set a locked return-value storage on the
    /// current function's prototype.
    IfcMapReturn,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        use kuna_decomp::fspec::{parameter_pieces_flags, ParameterPieces};
        // (kuna) `map return <func>::<storage> <decl>` — the cross-function arm,
        // as for `map param` above.  The storage grammar has no `::` of its own,
        // so the qualifier is unambiguous.
        if let Some(func) = peek_qualifier(s) {
            let text = s.rest();
            let mut parts = text.trim_start().splitn(2, char::is_whitespace);
            let first = parts.next().unwrap_or("");
            let tail = parts.next().unwrap_or("");
            let storage = split_qualifier(first).map(|(_, op)| op).unwrap_or_default();
            let dequalified = format!("{storage} {tail}");
            let mut stream = CommandStream::new(&dequalified);
            let (piece, _) =
                parse_storage_and_type(status, &mut stream, parameter_pieces_flags::TYPELOCK)?;
            return bind_func_return(status, &func, piece);
        }
        if dcp_mut(status)?.fd.is_none() {
            return Err(IfaceError::execution("No function loaded"));
        }
        let dcp = dcp_mut(status)?;
        let prog = dcp
            .conf
            .as_mut()
            .ok_or_else(|| IfaceError::execution("No load image present"))?;
        // C++: piece.addr = parse_machaddr(s,size,*dcp->conf->types).
        let (addr, _size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        s.skip_ws();
        // C++: piece.type = parse_type(s,name,dcp->conf).
        let (addr_size, word_size) = prog.arch().data_org();
        let org = crate::grammar::DataOrg { addr_size, word_size };
        let typetext = s.rest();
        let (ct, _name) = crate::grammar::parse_type(&typetext, prog.arch().types(), org)
            .map_err(|e| IfaceError::parse(e.explain().to_string()))?;
        let piece = ParameterPieces {
            addr,
            type_: Some(ct),
            flags: parameter_pieces_flags::TYPELOCK,
        };
        // The C++ `FuncProto::store` is always present (set by `setScope` at
        // Funcdata construction); the merged-tree load path leaves it null, so
        // attach the stand-alone internal store before writing the output (C++
        // `store->setOutput(piece)`).  Idempotent.
        let void_type = prog
            .arch()
            .types()
            .get_type_void()
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        // C++: dcp->fd->getFuncProto().setOutput(piece).
        let fd = dcp.fd.as_mut().expect("fd checked Some above");
        let fname = fd.get_name().to_string();
        let function_entry = fd.get_address().clone();
        fd.get_func_proto_mut().attach_internal_store(void_type);
        fd.get_func_proto_mut().set_output(&piece);
        // (kuna) C++ keeps this locked output live on the callee `Funcdata`, so a
        // caller's `ActionDefaultParams` (`fc->copy(otherfunc->getFuncProto())`)
        // picks up the custom (possibly stack-relative) return storage.  The
        // merged tree rebuilds callee prototypes from `PrototypePieces`, so park an
        // *output-only* pieces (no declared inputs → input recovery stays
        // model-driven, matching C++ `map return`) carrying the explicit output
        // storage.  Merge into any existing pending proto for this function.
        let previous = dcp.pending_prototypes.get(&fname).cloned();
        let entry = dcp.pending_prototype_entries.entry(function_entry)
            .or_insert_with(|| previous.unwrap_or(kuna_decomp::fspec::PrototypePieces {
                name: fname.clone(),
                first_var_arg_slot: -1,
                ..Default::default()
            }));
        entry.output_storage = Some(piece);
        prog.callwide_unavailable("selected function return storage is outside the full declaration ledger");
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcMapfunction`: `map function <addr> [name] [nocode]`.
    IfcMapfunction,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        {
            let dcp = dcp_mut(status)?;
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("No binary loaded"));
            }
        }
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        let (addr, _size) = parse_input_code_address(prog, s).map_err(IfaceError::parse)?;
        s.skip_ws();
        let mut name = s.read_token(); // optional
        if name.is_empty() {
            name = prog.arch().name_function(&addr);
        }
        let type_code = prog
            .arch()
            .types()
            .get_type_code()
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        let min_size = prog.arch().min_funcsymbol_size;
        let num_spaces = prog.arch().manage().num_spaces() as int4;
        let arch = prog.arch_mut();
        let (scope, basename) = arch
            .symboltab
            .find_create_scope_from_symbol_name(&name, "::", None, num_spaces)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        arch.symboltab
            .add_function(scope, &addr, &basename, min_size, type_code)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        // C++ `dcp->fd = scope->addFunction(addr,name)->getFunction()`: make the
        // newly-mapped function the current function so the override commands
        // (`override flow|prototype`, which require `dcp->fd != 0`) can attach to
        // it.  The C++ `getFunction()` lazily builds the Funcdata WITHOUT following
        // flow; the kuna boundary builds the same un-followed Funcdata (the real flow
        // follow runs at `load function`/`decompile`).
        let fd = prog
            .arch()
            .new_funcdata(&name, addr.clone(), UNBOUNDED_SIZE)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        // Make the function loadable by `load function <name>` (the console boundary).
        prog.register_symbol(&name, addr);
        // C++ reads an optional trailing "nocode" keyword (setNoCode on fd).
        s.skip_ws();
        let nocode = s.read_token();
        let dcp = dcp_mut(status)?;
        dcp.fd = Some(fd);
        if nocode == "nocode" {
            if let Some(fd) = dcp.fd.as_mut() {
                fd.set_no_code(true);
            }
        }
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcMapexternalref`: `map externalref <addr> <ref> [name]`.
    IfcMapexternalref,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let _dcp = dcp_mut(status)?;
        Err(engine_unavailable("parse_machaddr + Scope::addExternalRef"))
    }
);

decomp_command!(
    /// C++ `IfcMaplabel`: `map label <name> <address>`.
    IfcMaplabel,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let name = s.read_token();
        if name.is_empty() {
            return Err(IfaceError::parse("Need label name and address"));
        }
        {
            let dcp = dcp_mut(status)?;
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("No load image present"));
            }
        }
        use kuna_decomp::varnode::varnode_flags;
        let fd_present = dcp_mut(status)?.fd.is_some();
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        let (addr, _size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        let lab_type = prog
            .arch()
            .types()
            .get_base(1, kuna_decomp::dtype::type_metatype::TYPE_UNKNOWN)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        if fd_present {
            // C++ fd-local form.
            let fd = dcp.fd.as_mut().expect("fd checked Some above");
            let scope_local = fd.get_scope_local_mut().ok_or_else(|| {
                IfaceError::execution("Function has no local scope (no stack space)")
            })?;
            let sym = scope_local
                .add_code_label(&addr, &name, lab_type)
                .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
            scope_local.set_attribute(sym, varnode_flags::namelock | varnode_flags::typelock);
            return Ok(());
        }
        let arch = prog.arch_mut();
        let gscope = arch
            .symboltab
            .get_global_scope()
            .ok_or_else(|| IfaceError::execution("No global scope"))?;
        let sym = arch
            .symboltab
            .add_code_label(gscope, &addr, &name, lab_type)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        arch.symboltab.set_attribute(sym, varnode_flags::namelock | varnode_flags::typelock);
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcMapconvert`: `map convert <format> <value> <addr> <hash>`
    /// (ifacedecomp.cc:735).  Add an EquateSymbol forcing the display format of
    /// the constant `value` (parsed as hex) at the dynamic location.
    IfcMapconvert,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        use kuna_decomp::database::symbol_dispflags;
        if dcp_mut(status)?.fd.is_none() {
            return Err(IfaceError::execution("No function loaded"));
        }
        // C++ `s >> name`: the format token.
        let name = s.read_token();
        let format = match name.as_str() {
            "hex" => symbol_dispflags::FORCE_HEX,
            "dec" => symbol_dispflags::FORCE_DEC,
            "bin" => symbol_dispflags::FORCE_BIN,
            "oct" => symbol_dispflags::FORCE_OCT,
            "char" => symbol_dispflags::FORCE_CHAR,
            _ => return Err(IfaceError::parse("Bad convert format")),
        };
        // C++ `s >> ws >> hex >> value`: the constant value, always hexadecimal.
        let value = parse_hex_u64(s).map_err(IfaceError::parse)?;
        let dcp = dcp_mut(status)?;
        let prog = dcp
            .conf
            .as_mut()
            .ok_or_else(|| IfaceError::execution("No load image present"))?;
        // C++ `parse_machaddr(s,size,*dcp->conf->types)`: the pc address of the hash.
        let (addr, _size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        // C++ `s >> hex >> hash`: the dynamic-hash value.
        let hash = parse_hex_u64(s).map_err(IfaceError::parse)?;
        // C++ EquateSymbol type is getBase(1,TYPE_UNKNOWN).
        let base1 = prog
            .arch()
            .types()
            .get_base(1, kuna_decomp::dtype::type_metatype::TYPE_UNKNOWN)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        let fd = dcp.fd.as_mut().expect("fd checked Some above");
        let scope_local = fd.get_scope_local_mut().ok_or_else(|| {
            IfaceError::execution("Function has no local scope (no stack space)")
        })?;
        scope_local
            .add_equate_symbol("", format, value, &addr, hash, base1)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcMapunionfacet`: `map unionfacet <union> <field> <addr> <hash>`.
    IfcMapunionfacet,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        // C++ ifacedecomp.cc:774-799.
        use kuna_decomp::dtype::type_metatype;
        use kuna_decomp::varnode::varnode_flags;
        {
            let dcp = dcp_mut(status)?;
            if dcp.fd.is_none() {
                return Err(IfaceError::execution("No function loaded"));
            }
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("No load image present"));
            }
        }
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        s.skip_ws();
        let union_name = s.read_token();
        let ct = prog
            .arch()
            .types()
            .find_by_name(&union_name)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?
            .filter(|t| t.get_metatype() == type_metatype::TYPE_UNION)
            .ok_or_else(|| IfaceError::parse(format!("Bad union data-type: {union_name}")))?;
        s.skip_ws();
        let field_num = s.read_int();
        if field_num < -1 || field_num >= ct.num_depend() {
            return Err(IfaceError::parse("Bad field index"));
        }
        let (addr, _size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        let hash = parse_hex_u64(s).map_err(IfaceError::parse)?;
        // C++ builds the symbol name "unionfacet<n>_<hexoff>".
        let sym_name = format!("unionfacet{}_{:x}", field_num + 1, addr.get_offset());
        let fd = dcp.fd.as_mut().expect("fd checked Some above");
        let scope_local = fd.get_scope_local_mut().ok_or_else(|| {
            IfaceError::execution("Function has no local scope (no stack space)")
        })?;
        let sym = scope_local
            .add_union_facet_symbol(&sym_name, ct, field_num, &addr, hash)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        scope_local.set_attribute(sym, varnode_flags::typelock | varnode_flags::namelock);
        Ok(())
    }
);

// --- disassemble [addr1 addr2] (ifacedecomp.cc:806) ------------------------

/// C++ `IfaceAssemblyEmit` (`ifacedecomp.hh:71`): the [`AssemblyEmit`] sink that
/// `IfcPrintdisasm` feeds, formatting one `<addr>: <mnem><pad><body>` line per
/// instruction into the bulk-output buffer.
///
/// The mnemonic is left-justified to a fixed field width (C++ `mnemonicpad=10`)
/// before the operand body.  The one deliberate deviation from the verbatim C++
/// (which pads unconditionally) is that the pad is suppressed for an empty body:
/// the kuna `<stringmatch>` matcher uses the `regex` crate whose `$` rejects a
/// line with trailing whitespace, so an operand-less instruction (e.g. `ARHL`)
/// must render with no trailing spaces.
struct IfaceAssemblyEmit<'a> {
    out: &'a mut String,
}

impl kuna_sleigh::translate::AssemblyEmit for IfaceAssemblyEmit<'_> {
    fn dump(&mut self, addr: &kuna_base::address::Address, mnem: &str, body: &str) {
        // C++ `addr.printRaw(*s)` -> "0x...." (hex width = 2 * address size).
        let _ = addr.print_raw(self.out);
        self.out.push_str(": ");
        self.out.push_str(mnem);
        if !body.is_empty() {
            let mut w = mnem.chars().count();
            while w < 10 {
                self.out.push(' ');
                w += 1;
            }
            self.out.push_str(body);
        }
        self.out.push('\n');
    }
}

decomp_command!(
    /// C++ `IfcPrintdisasm`: disassemble a range (or the current function if no
    /// addresses are given).
    IfcPrintdisasm,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        s.skip_ws();
        // Collect the listing into a buffer while holding the immutable program
        // borrow, then write it to the bulk-output stream (the redirected
        // `fileoptr` the datatest matcher reads — NOT the discarded `optr`).
        let mut out = String::new();
        {
            let dcp = dcp_mut(status)?;
            // C++: no args -> the current function's whole body; else two machine
            // addresses delimiting the range.
            let (mut addr, mut size): (kuna_base::address::Address, int4) = if s.eof() {
                match &dcp.fd {
                    None => return Err(IfaceError::execution("No function selected")),
                    Some(fd) => {
                        out.push_str(&format!("Assembly listing for {}\n", fd.get_name()));
                        (fd.get_address().clone(), fd.get_size())
                    }
                }
            } else {
                let prog = match &dcp.conf {
                    None => return Err(IfaceError::execution("No load image present")),
                    Some(p) => p,
                };
                let (a1, _) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
                s.skip_ws();
                let (a2, _) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
                let sz = a2.get_offset().wrapping_sub(a1.get_offset()) as int4;
                (a1, sz)
            };
            let prog = dcp
                .conf
                .as_ref()
                .ok_or_else(|| IfaceError::execution("No load image present"))?;
            let trans = prog.arch().translate();
            let mut emit = IfaceAssemblyEmit { out: &mut out };
            // C++ loop: print one instruction, advance by its length, until the
            // requested byte count is exhausted.
            while size > 0 {
                let consumed = trans
                    .print_assembly(&mut emit, &addr)
                    .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
                if consumed <= 0 {
                    break;
                }
                addr = &addr + i64::from(consumed);
                size -= consumed;
            }
        }
        status.file_out(&out);
        Ok(())
    }
);

// --- dump / binary (ifacedecomp.cc:843, 860) -------------------------------

decomp_command!(
    /// C++ `IfcDump`: hex-dump a memory range (`dump <addr+size>`).
    IfcDump,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let _dcp = dcp_mut(status)?;
        Err(engine_unavailable("parse_machaddr + LoadImage::load"))
    }
);

decomp_command!(
    /// C++ `IfcDumpbinary`: dump bytes to a file (`binary <addr+size>
    /// <filename>`).
    IfcDumpbinary,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let _dcp = dcp_mut(status)?;
        Err(engine_unavailable("parse_machaddr + LoadImage::load (binary dump)"))
    }
);

// --- decompile (ifacedecomp.cc:889) ----------------------------------------

decomp_command!(
    /// C++ `IfcDecompile`: decompile the current function.
    ///
    /// The "No function selected" guard, the "No code for <name>" early return,
    /// the "Clearing old decompilation" notice, and the "Decompiling <name>"
    /// line are ported faithfully; the `allacts.getCurrent()->reset/perform`
    /// drive needs the unported `Architecture::allacts` integration (the
    /// per-function action wiring), so the trailing
    /// "Decompilation complete"/"Break at ..." text is produced by the engine
    /// drive once it lands.
    IfcDecompile,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let command_seq = status.command_seq;
        // Read the per-function values + take the program out so the engine work
        // borrows neither `status` nor `dcp` while the console output is written.
        let mapped_before: Vec<(kuna_base::address::Address, int4)> = dcp_mut(status)?
            .fd
            .as_ref()
            .map(|fd| fd.mapped_symbol_specs().into_iter().map(|(_, ty, addr, _)| (addr, ty.get_size())).collect())
            .unwrap_or_default();
        let (name, has_no_code, proc_started, entry, size, mut mapped_symbols, usepoint_symbols, dynamic_symbols, object_assertions, pending_proto, all_pending_protos, mut prog) = {
            let dcp = dcp_mut(status)?;
            let (name, has_no_code, proc_started, entry, size, mapped_symbols, usepoint_symbols, dynamic_symbols, object_assertions) = match &dcp.fd {
                None => return Err(IfaceError::execution("No function selected")),
                Some(fd) => (
                    fd.get_name().to_string(),
                    fd.has_no_code(),
                    fd.is_proc_started(),
                    fd.get_address().clone(),
                    fd.get_size(),
                    // The console-mapped `map addr` symbols (carried across the
                    // IR rebuild below, which discards the current Funcdata).
                    crate::assertions::carried_symbols(fd),
                    // The console-added usepoint-scoped `type varnode %REG(pc)`
                    // symbols (e.g. retstruct's `tmp`), carried WITH their use
                    // address so `linkSymbol`'s usepoint query still binds them.
                    crate::assertions::carried_usepoint_symbols(fd),
                    // The console-added `map hash` dynamic symbols (likewise carried
                    // across so `ActionDynamicSymbols` can name the matched temps).
                    crate::assertions::carried_dynamic_symbols(fd),
                    kuna_decomp::kuna_stackobjectasserts::specs(fd).to_vec(),
                ),
            };
            // The `parse line extern <decl>` prototype stashed for this function
            // (C++ Architecture::setPrototype applies it to the queried Funcdata;
            // here the IR is rebuilt on `decompile`, so it is re-applied below).
            let pending_proto = dcp.pending_prototype_entries.get(&entry)
                .or_else(|| dcp.pending_prototypes.get(&name)).cloned();
            // All parsed prototypes (callees included).  C++ `setPrototype` locks each
            // declared function's `FuncProto` on its (lazily-built) Funcdata; here every
            // declared prototype is re-parked on its global FunctionSymbol below so a
            // caller's `ActionDefaultParams` can `fc->copy(otherfunc->getFuncProto())`.
            let all_pending_protos: Vec<_> = dcp.pending_prototypes.values().cloned()
                .map(|pieces| (None, pieces))
                .chain(dcp.pending_prototype_entries.iter().map(|(addr, pieces)| (Some(addr.clone()), pieces.clone())))
                .collect();
            match dcp.conf.take() {
                None => return Err(IfaceError::execution("No load image present")),
                Some(prog) => {
                    (name, has_no_code, proc_started, entry, size, mapped_symbols, usepoint_symbols, dynamic_symbols, object_assertions, pending_proto, all_pending_protos, prog)
                }
            }
        };
        // (kuna DWARF subtask 3) Append the DWARF stack LOCALS parked on this
        // function (by entry VMA) to the `mapped_symbols` re-seeded into the rebuilt
        // `Funcdata`'s `ScopeLocal` — each as a `typelock|namelock` stack symbol via
        // the same `seed_mapped_symbols` path a hand-typed `map addr` uses. So a
        // `-g` binary's `FILE *file` renders by its DWARF name+type instead of
        // `local_18`. Empty (no-op) for a function with no DWARF locals or the XML
        // datatest path (which parks none). A function-local `map addr` the user set
        // by hand still wins: `seed_mapped_symbols` skips an address already mapped
        // (`add_symbol`'s overlap arm), and the hand-mapped symbols come first.
        // A DWARF local the previous decompile already mapped stays as a
        // directive left it: carried as a Symbol, or as a name and type.
        let dwarf_locals = prog.dwarf_locals_for(entry.get_offset());
        let reserved_names = dwarf_locals.iter().map(|(name, _, _, _)| name.clone()).collect();
        let mut mapped_names = mapped_symbols.iter().map(|(name, _, _, _)| name.clone()).collect();
        for (mut name, ty, addr, flags) in dwarf_locals {
            if mapped_before.iter().any(|(mapped, size)| crate::kuna_dwarfstack::overlaps(&addr, ty.get_size(), mapped, *size)) {
                continue;
            }
            if ty.get_name().starts_with("dwarf_stack_") {
                name = crate::kuna_dwarfstack::local_name(&name, &mapped_names, &reserved_names);
            }
            mapped_names.insert(name.clone());
            mapped_symbols.push((name, ty, addr, flags));
        }
        // Re-park every parsed callee prototype on its global FunctionSymbol so the
        // pipeline's `ActionDefaultParams` copies the locked callee proto into the
        // call site (C++ `coreaction.cc:2385` `fc->copy(otherfunc->getFuncProto())`).
        // Functions without a declared prototype (or whose symbol is absent) are
        // unaffected — the default-model recovery still applies there.
        let all_pending_protos_empty = all_pending_protos.is_empty();
        for (address, pieces) in all_pending_protos {
            match address {
                Some(addr) => prog.arch_mut().set_function_prototype_pieces_at(&addr, pieces),
                None => prog.arch_mut().set_function_prototype_pieces(&pieces.name.clone(), pieces),
            }
        }
        // The `override flow` facts stashed for this function (re-seeded on the
        // rebuilt IR, like `pending_proto`/`mapped_symbols`).
        let mut flow_overrides = dcp_mut(status)?
            .pending_flow_overrides
            .get(&name)
            .cloned()
            .unwrap_or_default();
        // (kuna, Ghidra-gap) Apply the analysis's `call error(nonzero,…)` no-return facts
        // as CALL_RETURN flow overrides on the rebuilt IR — the SAME prune `decompile-all`
        // does — so the single-function console decompile does NOT overrun a no-returning
        // `call error` into the following function. `error_noreturn_callsites` is empty
        // unless the Listing + noreturn_error are on, so a listing-less session (datatest
        // path) is byte-identical. Only sites this function's flow visits are applied.
        if let Some(space) = entry.get_space() {
            for &off in &prog.arch().error_noreturn_callsites {
                flow_overrides.push((
                    kuna_base::address::Address::new(std::rc::Rc::clone(space), off),
                    kuna_decomp::overrides::flow_type::CALL_RETURN,
                ));
            }
        }
        // The `map param <i> <addr> <decl>` storage locks stashed for this
        // function (re-seeded on the rebuilt IR, like `pending_proto`).
        let mapped_params = {
            let dcp = dcp_mut(status)?;
            let original = dcp.pending_param_maps.get(&name).cloned().unwrap_or_default();
            let carried = dcp.fd.as_ref()
                .map(|fd| crate::kuna_paramasserts::carried(fd, &original))
                .unwrap_or(original);
            if !carried.is_empty() {
                dcp.pending_param_maps.insert(name.clone(), carried.clone());
            }
            carried
        };
        let prior_names = dcp_mut(status)?.local_names_for_rebuild();
        let (check_lines, expected) = {
            let dcp = dcp_mut(status)?;
            let pending = std::mem::take(&mut dcp.pending_local_checks);
            let touched: Vec<_> =
                pending.iter().enumerate().map(|(i, (_, symbol, retype))| (i, *symbol, retype.clone())).collect();
            let expected = dcp.fd.as_ref().map(|fd| crate::assertions::expected_locals(fd, &touched)).unwrap_or_default();
            (pending.into_iter().map(|(line, ..)| line).collect::<Vec<_>>(), expected)
        };
        let format_checks = std::mem::take(&mut dcp_mut(status)?.pending_format_checks);
        // The `override prototype` facts stashed for this function (re-seeded on the
        // rebuilt IR), consumed at flow time as `Override::applyPrototype`.  The
        // shared decompile step may discover further per-call-site printf/scanf
        // overrides on top of these; those come back as `step.discovered`.
        let proto_overrides = dcp_mut(status)?
            .pending_proto_overrides
            .get(&name)
            .cloned()
            .unwrap_or_default();
        if !flow_overrides.is_empty() || !mapped_params.is_empty() || !proto_overrides.is_empty() {
            prog.callwide_unavailable("flow or call-site prototype overrides require a new complete image proof");
        }
        crate::kuna_callwide::prepare(&mut prog);
        if has_no_code {
            dcp_mut(status)?.conf = Some(prog);
            status.out(&format!("No code for {name}\n"));
            return Ok(());
        }
        if proc_started {
            status.out("Clearing old decompilation\n");
            // C++: dcp->conf->clearAnalysis(dcp->fd).  The kuna decompile drive
            // rebuilds the Funcdata from scratch below, so the prior IR is
            // discarded the same way (no per-Funcdata clearAnalysis surface yet).
        }
        status.out(&format!("Decompiling {name}\n"));
        // The entry this drive targets, kept for the failure arm below (`entry`
        // itself is consumed by the shared decompile step).
        let stamp_addr = entry.clone();
        // C++: allacts.getCurrent()->reset(*fd); res = perform(*fd); then the
        // "Decompilation complete"/"Break at .." reporting.  The kuna decompile
        // drive (decompile_drive::decompile_func) installs the `decompile` root,
        // resets it, and runs the 252-pass perform loop to completion.
        //
        // (kuna) Adopt the IR `load function` / `load addr` already followed, when
        // this `decompile` is provably the same flow follow repeated.  Upstream
        // never repeats it (`IfcDecompile` re-runs the actions on `IfcFuncload`'s
        // Funcdata); kuna rebuilds because the seeds below are consumed at flow
        // time and the load applies none of them — so the rebuild is required
        // exactly when some seed is non-empty, and pure waste when none is.  Every
        // seed the drive would apply before/at flow time is checked, plus the
        // command counter (see `PristineFlow`), so anything at all between the two
        // commands falls back to the rebuild.
        let prefollowed = {
            let dcp = dcp_mut(status)?;
            let seeds_empty = mapped_symbols.is_empty()
                && usepoint_symbols.is_empty()
                && dynamic_symbols.is_empty()
                && object_assertions.is_empty()
                && pending_proto.is_none()
                && all_pending_protos_empty
                && mapped_params.is_empty()
                && proto_overrides.is_empty()
                && prior_names.is_empty();
            let stamp_matches = matches!(&dcp.pristine_flow, Some(p)
                if p.command_seq + 1 == command_seq
                    && p.name == name
                    && p.entry == entry
                    && p.size == size
                    && p.flow_overrides == flow_overrides);
            // The IR must also have been followed under the SAME architecture
            // configuration the drive will run with, because a `Funcdata` snapshots
            // the per-function flags into its ArchSeam handle when it is BUILT (see
            // `docs/spec/00-overview.md` §0.5) -- a flag flipped afterwards is
            // invisible to it.  Three things move between the load and the drive:
            //
            //  * `formatstring full` turns read-only propagation on around the drive so
            //    the printf format constant can be READ (on ARM it is a PC-relative
            //    literal-pool load that only folds with `fillin_read_only`).  The
            //    loaded IR snapshotted the flag OFF, so adopting it renders
            //    `printf((char *)(dat_52c + 0x51c), ...)` -- the format string never
            //    resolves and the varargs never get typed.
            //  * the watchdog arms its per-function deadline inside the drive
            //    (`kuna_fn_budget` is `None` on every console path).
            //  * ghidra mode stages name/dynamic/prototype-model recommendations that
            //    the drive takes; a follow that ran while they were still parked is
            //    not the same follow.
            let same_config = !prog.arch().analysis_formatstring.loop_pass()
                && prog.arch().kuna_fn_budget.is_none()
                && prog.arch().kuna_pending_name_recs.is_empty()
                && prog.arch().kuna_pending_dyn_recs.is_empty()
                && prog.arch().kuna_pending_proto_model.is_none();
            if seeds_empty && stamp_matches && same_config {
                dcp.adopted_flows += 1;
                dcp.fd.take()
            } else {
                None
            }
        };
        // The recipe that rebuilds what was just handed over, for the failure arm
        // below.  A drive that aborts (the GH-6904 LOSS-131 stub path) leaves the
        // console expected to still hold an un-decompiled `dcp.fd` for a following
        // `print C`; adopting the IR moves it into the drive, which consumes it, so
        // the error arm re-follows the SAME name/entry/size/overrides `load
        // function` used.  Only reached when a decompile fails, i.e. never on a
        // healthy run and never on the parity corpora.
        let adopted_recipe = prefollowed.as_ref().and_then(|_| {
            dcp_mut(status).ok().and_then(|dcp| dcp.pristine_flow.take())
        });
        dcp_mut(status)?.pristine_flow = None;
        // (DIV-66) Routed through the SHARED step so this console command and the
        // whole-binary loop (`project::decompile_targets`) run the identical
        // pipeline — including the FormatStringAnalyzer half-B override /
        // re-decompile loop, which used to live only here.
        prog.arch_mut().kuna_prior_names = prior_names;
        prog.arch_mut().kuna_record_names = true;
        let step = {
            let dcp = dcp_mut(status)?;
            let (arch, extent) = prog.arch_and_declared_extents();
            crate::decompile_step::decompile_one_prefollowed(
                arch,
                &name,
                entry,
                size,
                &crate::decompile_step::DecompileSeed {
                    purpose: kuna_decomp::decompile_drive::DrivePurpose::SingleFunction,
                    mapped_symbols: &mapped_symbols,
                    usepoint_symbols: &usepoint_symbols,
                    dynamic_symbols: &dynamic_symbols,
                    object_assertions: &object_assertions,
                    pending_proto: pending_proto.as_ref(),
                    flow_overrides: &flow_overrides,
                    mapped_params: &mapped_params,
                },
                &proto_overrides,
                prefollowed,
                &|vma, callee| {
                    (!dcp.pending_flow_overrides.contains_key(callee)
                        && !dcp.pending_proto_overrides.contains_key(callee)
                        && !dcp.pending_param_maps.contains_key(callee))
                    .then(|| extent(vma))
                },
            )
        };
        prog.arch_mut().kuna_prior_names = Default::default();
        prog.arch_mut().kuna_record_names = false;
        let result = step.result;
        if !step.discovered.is_empty() {
            status.out("Re-decompiling with format-string varargs typing\n");
        }
        // Persist the discovered call-site overrides for any later re-decompile of
        // this function (the `pending_proto_overrides` precedent).
        for (callpoint, pieces) in step.discovered {
            dcp_mut(status)?
                .pending_proto_overrides
                .entry(name.clone())
                .or_default()
                .push((callpoint, pieces));
        }
        // Restore the program (and the fresh Funcdata on success) regardless.
        if let (Err(error), Some(recipe)) = (&result, adopted_recipe) {
            // Re-follow the adopted IR so the console is left holding the same
            // un-decompiled `dcp.fd` the rebuild path would have left (see
            // `adopted_recipe`).  A drive stopped at its budget or memory limit
            // keeps a shell built without following again: that follow would
            // run past the limit that just stopped the drive.  A command that
            // reads the IR follows it then (`follow_stopped_flow`).
            if kuna_decomp::decompile_drive::is_budget_stop(error) {
                if let Ok(fd) = kuna_decomp::decompile_drive::budget_stop_shell(
                    prog.arch(),
                    &recipe.name,
                    recipe.entry.clone(),
                    recipe.size,
                ) {
                    let dcp = dcp_mut(status)?;
                    dcp.fd = Some(fd);
                    dcp.stopped_flow = Some(recipe);
                }
            } else if let Ok(fd) = build_and_follow_flow_with_override(
                prog.arch_mut(),
                &recipe.name,
                recipe.entry.clone(),
                recipe.size,
                &recipe.flow_overrides,
            ) {
                dcp_mut(status)?.fd = Some(fd);
            }
        }
        let dcp = dcp_mut(status)?;
        dcp.conf = Some(prog);
        match result {
            Ok(fd) => {
                // (kuna `--assert`) Every flow override the follower REFUSED, named
                // in the console's own command spelling so a front-end driving
                // `decomp_dbg` can pair each line with the `override flow` it sent.
                // The refusal is reported here and not at `override flow` time
                // because nothing can be applied until flow has followed.
                let refusals: Vec<String> = fd
                    .kuna_rejected_flow_overrides()
                    .iter()
                    .map(|(addr, type_, reason)| {
                        format!(
                            "Rejected override flow {:#x} {}: {reason}\n",
                            addr.get_offset(),
                            kuna_decomp::overrides::Override::type_to_string(*type_)
                        )
                    })
                    .chain(fd.kuna_rejected_callee_overrides().iter().flat_map(|(site, _, reason)| {
                        dcp.pending_callee_overrides
                            .get(&name)
                            .into_iter()
                            .flatten()
                            .filter(move |(at, _)| at == site)
                            .map(move |(at, callee)| {
                                format!(
                                    "Rejected override indirect {:#x} {callee}: {reason}\n",
                                    at.get_offset()
                                )
                            })
                    }))
                    .chain(format_checks.iter().filter(|(at, format, value)| {
                        !crate::kuna_constformat::holds(&fd, at, format, *value)
                    }).map(|(at, format, value)| {
                        format!(
                            "Rejected {}: {}\n",
                            crate::kuna_constformat::console_line(at.get_offset(), format, *value),
                            crate::kuna_constformat::NOT_REPLAYED
                        )
                    }))
                    .collect();
                dcp.printed_checks = (!expected.is_empty()).then_some((check_lines, expected));
                dcp.fd = Some(fd);
                dcp.stopped_flow = None;
                for line in &refusals {
                    status.out(line);
                }
                // C++ res>=0 path: "Decompilation complete".
                status.out("Decompilation complete\n");
                Ok(())
            }
            Err(e) => {
                let msg = e.explain().to_string();
                // (kuna GH-6904) A *recoverable* per-function abort — the pipeline
                // hit a documented un-ported stub (LOSS-131) and unwound, discarding
                // this function's half-built IR — degrades gracefully instead of
                // poisoning the whole console session.  This mirrors the C++
                // `IfcProduceC::iterationCallback` catch (`ifacedecomp.cc:2402`):
                // print "Skipping <name>: <err>" and continue, so a subsequent
                // `print C` still renders (the prior, un-decompiled `dcp.fd`) and a
                // datatest's `<stringmatch>` rules are evaluated rather than the
                // whole file being marked an execution error.  Only the LOSS-131
                // stub-abort is swallowed; a genuine fatal `IfaceExecutionError`
                // (e.g. "No function selected") still propagates.  The whole-corpus
                // (675/675) is inert here: no datatest function aborts, so this arm
                // is never reached for them.
                // Stamp the reason on the retained (un-decompiled) Funcdata: it
                // has no structured blocks, so a following `print C` would
                // otherwise emit the generic "structuring declined" shell and hide
                // the abort.  Guarded on the address so a stale, unrelated function
                // is never mislabeled.  Stamped for EVERY per-function abort, not
                // only the swallowed one: a `decompile` that raised leaves the same
                // shell behind, and a front-end that reads only the C (`kuna
                // decompile`'s text surface) cannot otherwise tell it from a
                // genuinely empty function.
                if let Some(fd) = dcp.fd.as_mut() {
                    if fd.get_address() == &stamp_addr {
                        fd.set_kuna_pipeline_failure(&msg);
                    }
                }
                if msg.contains("LOSS-131") {
                    status.out(&format!("Skipping {name}: {msg}\n"));
                    Ok(())
                } else {
                    Err(IfaceError::execution(msg))
                }
            }
        }
    }
);

// --- print C ... (ifacedecomp.cc:923-987) ----------------------------------

decomp_command!(
    /// C++ `IfcPrintCFlat`: `print C flat`.
    IfcPrintCFlat,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("PrintLanguage::docFunction (flat) (Architecture::print)"))
    }
);

decomp_command!(
    /// C++ `IfcPrintCGlobals`: `print C globals`.
    IfcPrintCGlobals,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image present"));
        }
        Err(engine_unavailable("PrintLanguage::docAllGlobals (Architecture::print)"))
    }
);

decomp_command!(
    /// C++ `IfcPrintCTypes`: `print C types` — render every user-defined
    /// data-type as C definitions (`PrintLanguage::docTypeDefinitions`,
    /// `ifacedecomp.cc:960`).  Output goes to the bulk stream (`fileoptr`),
    /// mirroring `print C` (`IfcPrintCStruct` below): render with `dcp`
    /// borrowed, then write to the status.  Returns nothing (an empty string)
    /// when no user types are interned — empty is not an error.
    IfcPrintCTypes,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let text = {
            let dcp = dcp_mut(status)?;
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("No load image present"));
            }
            let prog = dcp.conf.as_mut().expect("conf checked non-None above");
            print_c_types(prog.arch_mut())
        };
        status.file_out(&text);
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcPrintCXml`: `print C xml`.
    IfcPrintCXml,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("PrintLanguage::docFunction (xml markup) (Architecture::print)"))
    }
);

decomp_command!(
    /// C++ `IfcPrintCStruct`: `print C` — the headline command of the datatests
    /// (231 `<com>print C</com>` uses).
    IfcPrintCStruct,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        // The kuna print drive (decompile_drive::print_c) renders the function
        // through the owned PrintC.  Output goes to the bulk stream (fileoptr),
        // which the Python tools capture via `openfile write`.  Render the C with
        // `dcp` borrowed, then drop the borrow before writing to the status.
        let (c, refusals) = {
            let dcp = dcp_mut(status)?;
            if dcp.fd.is_none() {
                return Err(IfaceError::execution("No function selected"));
            }
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("No load image present"));
            }
            let fd = dcp.fd.take().expect("fd checked non-None above");
            let (text, spent) = {
                let prog = dcp.conf.as_mut().expect("conf checked non-None above");
                let budget = kuna_decomp::decompile_drive::RenderBudget::enter(prog.arch(), &fd);
                let text = print_c(prog.arch_mut(), &fd);
                (text, budget.error())
            };
            dcp.fd = Some(fd);
            if let Some(err) = spent {
                return Err(IfaceError::execution(err.explain()));
            }
            let mut refusals: Vec<String> = match (dcp.printed_checks.take(), dcp.conf.as_ref(), dcp.fd.as_ref()) {
                (Some((lines, expected)), Some(prog), Some(fd)) => {
                    crate::assertions::check_printed(prog.arch(), fd, &text, &expected)
                        .into_iter()
                        .filter_map(|(i, shown)| match shown {
                            crate::assertions::Shown::Refused(reason) => Some(format!("Rejected {}: {reason}\n", lines[i])),
                            crate::assertions::Shown::AppliedAs(_) => None,
                        })
                        .collect()
                }
                _ => Vec::new(),
            };
            if let (Some(prog), Some(fd)) = (&dcp.conf, &dcp.fd) {
                if let Some((crate::kuna_prototype_inputs::Source::Command(line), reason)) =
                    prog.prototype_checks.check(prog.arch(), fd)
                {
                    refusals.push(format!("Prototype input warning for {line}\t{reason}\n"));
                }
            }
            (text, refusals)
        };
        status.file_out(&c);
        for line in &refusals {
            status.out(line);
        }
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcPrintLanguage`: `print language <langname>`.
    IfcPrintLanguage,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        s.skip_ws();
        if s.eof() {
            return Err(IfaceError::parse("No print language specified"));
        }
        Err(engine_unavailable("Architecture::setPrintLanguage + docFunction"))
    }
);

// --- print raw (ifacedecomp.cc:1018) ---------------------------------------

decomp_command!(
    /// C++ `IfcPrintRaw`: `print raw` — dump the function's raw p-code.
    IfcPrintRaw,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        // C++: dcp->fd->printRaw(*status->fileoptr).  Render the SSA listing
        // against the real Architecture (register-name resolution + default
        // size) and write it to the bulk stream, mirroring `print C`.
        let raw = {
            let dcp = dcp_mut(status)?;
            dcp.follow_stopped_flow();
            if dcp.fd.is_none() {
                return Err(IfaceError::execution("No function selected"));
            }
            let fd = dcp.fd.take().expect("fd checked non-None above");
            let res = {
                let prog = dcp
                    .conf
                    .as_ref()
                    .ok_or_else(|| IfaceError::execution("No load image present"))?;
                kuna_decomp::funcdata_printraw::print_raw(prog.arch(), &fd)
            };
            dcp.fd = Some(fd);
            res.map_err(IfaceError::execution)?
        };
        status.file_out(&raw);
        Ok(())
    }
);

// --- list action / override / prototypes (ifacedecomp.cc:1029-1079) --------

decomp_command!(
    /// `print stack objects`: logical frame objects and byte-definition families.
    IfcPrintStackObjects,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let text = {
            let dcp = dcp_mut(status)?;
            let fd = dcp.fd.as_ref().ok_or_else(|| IfaceError::execution("No function selected"))?;
            kuna_decomp::kuna_stackobjects::describe(fd)
        };
        status.file_out(&text);
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcListaction`: `list action`.
    IfcListaction,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("Decompile action not loaded"));
        }
        Err(engine_unavailable("ActionDatabase::getCurrent()->print"))
    }
);

decomp_command!(
    /// C++ `IfcListOverride`: `list override`.
    IfcListOverride,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        let name = match &dcp.fd {
            None => return Err(IfaceError::execution("No function selected")),
            Some(fd) => fd.get_name().to_string(),
        };
        status.out(&format!("Function: {name}\n"));
        Err(engine_unavailable("Override::printRaw"))
    }
);

decomp_command!(
    /// C++ `IfcListprototypes`: `list prototypes`.
    IfcListprototypes,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image present"));
        }
        Err(engine_unavailable("Architecture::protoModels (prototype list)"))
    }
);

// --- set context / set track (ifacedecomp.cc:1087, 1131) -------------------

decomp_command!(
    /// C++ `IfcSetcontextrange`: `set context <name> <value> [start end]`.
    IfcSetcontextrange,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        {
            let dcp = dcp_mut(status)?;
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("No load image present"));
            }
        }
        let name = s.read_token();
        s.skip_ws();
        if name.is_empty() {
            return Err(IfaceError::parse("Missing context variable name"));
        }
        // C++: s.unsetf(...); uintm value=0xbadbeef; s>>value (user base);
        //      "Missing context value" if unchanged.
        let valtok = s.read_token();
        let value = match parse_userbase_u32(&valtok) {
            Some(v) => v,
            None => return Err(IfaceError::parse("Missing context value")),
        };
        s.skip_ws();
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        if s.eof() {
            // No range indicates a default value: context->setVariableDefault.
            prog.arch().with_context_db_mut(|db| db.set_variable_default(name.as_bytes(), value))
                .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
            prog.callwide_unavailable("decode context was asserted after object loading");
            return Ok(());
        }
        // Otherwise parse the [begin,end) range.
        let (addr1, _s1) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        let (addr2, _s2) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        if addr1.is_invalid() || addr2.is_invalid() {
            return Err(IfaceError::parse("Invalid address range"));
        }
        if addr2 <= addr1 {
            return Err(IfaceError::parse("Bad address range"));
        }
        prog.arch()
            .with_context_db_mut(|db| db.set_variable_region(name.as_bytes(), &addr1, &addr2, value))
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        prog.callwide_unavailable("decode context was asserted after object loading");
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcSettrackedrange`: `set track <name> <value> [start end]`.
    IfcSettrackedrange,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        {
            let dcp = dcp_mut(status)?;
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("No load image present"));
            }
        }
        let name = s.read_token();
        s.skip_ws();
        if name.is_empty() {
            return Err(IfaceError::parse("Missing tracked register name"));
        }
        // C++: s.unsetf(...); uintb value=0xbadbeef; s>>value (user base).
        let valtok = s.read_token();
        let value = match parse_userbase_u64(&valtok) {
            Some(v) => v,
            None => return Err(IfaceError::parse("Missing context value")),
        };
        s.skip_ws();
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        let loc = prog
            .arch()
            .get_register_varnode(name.as_bytes())
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        if s.eof() {
            // No range: append to the default tracked set.
            prog.arch().with_context_db_mut(|db| {
                let track = db.get_tracked_default();
                track.push(kuna_sleigh::globalcontext::TrackedContext { loc, val: value });
            });
            prog.callwide_unavailable("tracked register assertions require a new complete image proof");
            return Ok(());
        }
        let (addr1, _s1) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        let (addr2, _s2) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        if addr1.is_invalid() || addr2.is_invalid() {
            return Err(IfaceError::parse("Invalid address range"));
        }
        if addr2 <= addr1 {
            return Err(IfaceError::parse("Bad address range"));
        }
        prog.arch().with_context_db_mut(|db| {
            // C++ createSet(addr1,addr2); track = def (copy default as base); push.
            let def = db.get_tracked_default().clone();
            let track = db.create_set(&addr1, &addr2);
            *track = def;
            track.push(kuna_sleigh::globalcontext::TrackedContext { loc, val: value });
        });
        prog.callwide_unavailable("tracked register assertions require a new complete image proof");
        Ok(())
    }
);

// --- break action / break start (ifacedecomp.cc:1182, 1208) ----------------

decomp_command!(
    /// C++ `IfcBreakaction`: `break action <actionname>`.
    IfcBreakaction,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let specify = s.read_token();
        s.skip_ws();
        let dcp = dcp_mut(status)?;
        if specify.is_empty() {
            return Err(IfaceError::execution("No action/rule specified"));
        }
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("Decompile action not loaded"));
        }
        Err(engine_unavailable("ActionDatabase::getCurrent()->setBreakPoint(break_action)"))
    }
);

decomp_command!(
    /// C++ `IfcBreakstart`: `break start <actionname>`.
    IfcBreakstart,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let specify = s.read_token();
        s.skip_ws();
        let dcp = dcp_mut(status)?;
        if specify.is_empty() {
            return Err(IfaceError::execution("No action/rule specified"));
        }
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("Decompile action not loaded"));
        }
        Err(engine_unavailable("ActionDatabase::getCurrent()->setBreakPoint(break_start)"))
    }
);

// --- print tree varnode / block (ifacedecomp.cc:1231, 1245) ----------------

decomp_command!(
    /// C++ `IfcPrintTree`: `print tree varnode`.
    IfcPrintTree,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("Funcdata::printVarnodeTree"))
    }
);

decomp_command!(
    /// C++ `IfcPrintBlocktree`: `print tree block`.
    IfcPrintBlocktree,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("Funcdata::printBlockTree"))
    }
);

// --- print spaces (ifacedecomp.cc:1259) ------------------------------------

decomp_command!(
    /// C++ `IfcPrintSpaces`: `print spaces`.
    IfcPrintSpaces,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image present"));
        }
        Err(engine_unavailable("AddrSpaceManager::getSpace (space listing)"))
    }
);

// --- print high (ifacedecomp.cc:1296) --------------------------------------

decomp_command!(
    /// C++ `IfcPrintHigh`: `print high <name>`.
    IfcPrintHigh,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("Funcdata::findHigh + HighVariable::printInfo"))
    }
);

// --- print parammeasures (ifacedecomp.cc:1316) -----------------------------

decomp_command!(
    /// C++ `IfcPrintParamMeasures`: `print parammeasures`.
    IfcPrintParamMeasures,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("ParamIDAnalysis::savePretty (paramid.cc)"))
    }
);

// --- rename / remove / retype / isolate (ifacedecomp.cc:1332-1443) ---------

decomp_command!(
    /// C++ `IfcRename`: `rename <oldname> <newname>` (ifacedecomp.cc:1332).
    ///
    /// (kuna) Resolved by `crate::kuna_hightarget::apply_local`, which also
    /// reaches a register-resident local (a HighVariable the printer named, with
    /// no Symbol behind it) and reads `oldname` against the output the renames
    /// since the last `decompile` started from.
    IfcRename,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        s.skip_ws();
        let oldname = s.read_token();
        s.skip_ws();
        let newname = s.read_token();
        s.skip_ws();
        if oldname.is_empty() {
            return Err(IfaceError::parse("Missing old symbol name"));
        }
        if newname.is_empty() {
            return Err(IfaceError::parse("Missing new name"));
        }
        let dcp = dcp_mut(status)?;
        let maxduplicates = kuna_decomp::kuna_dynamichashmax::MAX_DUPLICATES;
        dcp.local_symbol_fd(&oldname)?;
        let (Some(fd), arch) = (dcp.fd.as_mut(), dcp.conf.as_ref().map(|p| p.arch())) else {
            return Err(IfaceError::execution("no function selected"));
        };
        let symbol = crate::kuna_hightarget::apply_local(fd, &oldname, &newname, None, maxduplicates, arch)
            .map_err(IfaceError::execution)?;
        dcp.remember_local_edit();
        if let Some(symbol) = symbol {
            dcp.pending_local_checks.push((format!("rename {oldname} {newname}"), symbol, None));
        }
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcRemove`: `remove <symbolname>`.
    IfcRemove,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let _dcp = dcp_mut(status)?;
        s.skip_ws();
        let name = s.read_token();
        if name.is_empty() {
            return Err(IfaceError::parse("Missing symbol name"));
        }
        Err(engine_unavailable("IfaceDecompData::readSymbol + Scope::removeSymbol"))
    }
);

decomp_command!(
    /// C++ `IfcRetype`: `retype <symbolname> <typedeclaration>`
    /// (ifacedecomp.cc:1390).  Change the data-type (and optionally the name) of
    /// a symbol resolved by name in the current function's scope (resolved as
    /// `IfcRename` resolves it).
    IfcRetype,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        s.skip_ws();
        let name = s.read_token();
        if name.is_empty() {
            return Err(IfaceError::parse("Must specify name of symbol"));
        }
        // C++: ct = parse_type(s,newname,dcp->conf).
        let (ct, newname, typetext) = {
            let dcp = dcp_mut(status)?;
            let prog = dcp
                .conf
                .as_ref()
                .ok_or_else(|| IfaceError::execution("No load image present"))?;
            s.skip_ws();
            let (addr_size, word_size) = prog.arch().data_org();
            let org = crate::grammar::DataOrg { addr_size, word_size };
            let typetext = s.rest();
            let (ct, newname) = crate::grammar::parse_type(&typetext, prog.arch().types(), org)
                .map_err(|e| IfaceError::parse(e.explain().to_string()))?;
            (ct, newname, typetext)
        };
        let dcp = dcp_mut(status)?;
        let maxduplicates = kuna_decomp::kuna_dynamichashmax::MAX_DUPLICATES;
        dcp.local_symbol_fd(&name)?;
        let (Some(fd), arch) = (dcp.fd.as_mut(), dcp.conf.as_ref().map(|p| p.arch())) else {
            return Err(IfaceError::execution("no function selected"));
        };
        let symbol = crate::kuna_hightarget::apply_local(fd, &name, &newname, Some(ct.clone()), maxduplicates, arch)
            .map_err(IfaceError::execution)?;
        dcp.remember_local_edit();
        if let Some(symbol) = symbol {
            dcp.pending_local_checks.push((format!("retype {name} {}", typetext.trim()), symbol, Some(ct)));
        }
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcIsolate`: `isolate <name>` (ifacedecomp.cc:1423), resolved as
    /// `IfcRename` resolves its name (`crate::kuna_hightarget::isolate_local`).
    IfcIsolate,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        s.skip_ws();
        let symbol_name = s.read_token();
        if symbol_name.is_empty() {
            return Err(IfaceError::parse("Missing symbol name"));
        }
        let dcp = dcp_mut(status)?;
        let maxduplicates = kuna_decomp::kuna_dynamichashmax::MAX_DUPLICATES;
        dcp.local_symbol_fd(&symbol_name)?;
        let (Some(fd), arch) = (dcp.fd.as_mut(), dcp.conf.as_ref().map(|p| p.arch())) else {
            return Err(IfaceError::execution("no function selected"));
        };
        crate::kuna_hightarget::isolate_local(fd, &symbol_name, maxduplicates, arch)
            .map_err(IfaceError::execution)?;
        Ok(())
    }
);

// --- print varnode / cover ... (ifacedecomp.cc:1540-1693) ------------------

decomp_command!(
    /// C++ `IfcPrintVarnode`: `print varnode <varnode>`.
    IfcPrintVarnode,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let _dcp = dcp_mut(status)?;
        // C++ reads the varnode (which throws "No function selected" if fd==0).
        Err(engine_unavailable("IfaceDecompData::readVarnode (parse_varnode)"))
    }
);

decomp_command!(
    /// C++ `IfcPrintCover`: `print cover high <name>`.
    IfcPrintCover,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("HighVariable::printCover"))
    }
);

decomp_command!(
    /// C++ `IfcVarnodehighCover`: `print cover varnodehigh <varnode>`.
    IfcVarnodehighCover,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let _dcp = dcp_mut(status)?;
        Err(engine_unavailable("IfaceDecompData::readVarnode + HighVariable cover"))
    }
);

decomp_command!(
    /// C++ `IfcVarnodeCover`: `print cover varnode <varnode>`.
    IfcVarnodeCover,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let _dcp = dcp_mut(status)?;
        Err(engine_unavailable("IfaceDecompData::readVarnode + Cover::print"))
    }
);

decomp_command!(
    /// C++ `IfcPrintExtrapop`: `print extrapop [<varname>]`.
    IfcPrintExtrapop,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("Funcdata extrapop reporting"))
    }
);

// --- name varnode / type varnode (ifacedecomp.cc:1695, 1734) ---------------

decomp_command!(
    /// C++ `IfcNameVarnode`: `name varnode <varnode> <name>`.
    IfcNameVarnode,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let _dcp = dcp_mut(status)?;
        Err(engine_unavailable("IfaceDecompData::readVarnode + Funcdata::nameRecommend"))
    }
);

decomp_command!(
    /// C++ `IfcTypeVarnode`: `type varnode <varnode> <typedeclaration>`
    /// (ifacedecomp.cc:1734-1762).  Type-lock a specific varnode's storage to a
    /// data-type by adding an isolated, type-locked Symbol to the function's
    /// local scope.
    IfcTypeVarnode,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        if dcp_mut(status)?.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        use kuna_decomp::varnode::varnode_flags;
        let dcp = dcp_mut(status)?;
        let prog = dcp
            .conf
            .as_mut()
            .ok_or_else(|| IfaceError::execution("No load image present"))?;
        // C++: Address loc(parse_varnode(s,size,pc,uq,*dcp->conf->types)).
        let (loc, size, pc, _uq) = parse_varnode(prog, s).map_err(IfaceError::parse)?;
        s.skip_ws();
        // C++: ct = parse_type(s,name,dcp->conf).
        let (addr_size, word_size) = prog.arch().data_org();
        let org = crate::grammar::DataOrg { addr_size, word_size };
        let typetext = s.rest();
        let (ct, name) = crate::grammar::parse_type(&typetext, prog.arch().types(), org)
            .map_err(|e| IfaceError::parse(e.explain().to_string()))?;

        // C++: dcp->conf->clearAnalysis(dcp->fd) — clear analysis so the varnode
        // assignment takes effect on the next decompile (Funcdata::clear).
        let fd = dcp.fd.as_mut().expect("fd checked Some above");
        fd.clear();

        // The W4 scope hierarchy is not exposed across this boundary, so a varnode
        // with no natural sub-scope binds straight to the function-local scope
        // (the C++ fallback arm, which is taken for register storage like %EAX).
        let _ = (size, &pc);
        let scope_local = fd.get_scope_local_mut().ok_or_else(|| {
            IfaceError::execution("Function has no local scope (no stack space)")
        })?;
        let sym = scope_local
            .add_symbol(&name, ct, &loc, &pc)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        scope_local.set_attribute(sym, varnode_flags::typelock);
        scope_local.set_symbol_isolated(sym, true);
        if !name.is_empty() {
            scope_local.set_attribute(sym, varnode_flags::namelock);
        }
        let scope_name = scope_local.full_name();
        let sym_name = name; // the console echoes sym->getName()
        // C++ writes to status->fileoptr (the bulk output stream).
        status.file_out(&format!(
            "Successfully added {sym_name} to scope {scope_name}\n"
        ));
        Ok(())
    }
);

// --- force varnode / datatype / goto (ifacedecomp.cc:1769-1831) ------------

decomp_command!(
    /// C++ `IfcForceFormat`: `force varnode <varnode> <format>` (ifacedecomp.cc:
    /// 1769-1788).  Mark a constant Varnode in the current function so it prints in
    /// one of hex/dec/oct/bin/char: read the varnode, build a dynamic (equate)
    /// Symbol over it, then force the integer display format and type-lock it.
    IfcForceFormat,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        use kuna_decomp::dtype::type_metatype;
        use kuna_decomp::varnode::varnode_flags;
        // C++ readVarnode begins with "if (fd==0) throw No function selected".
        if dcp_mut(status)?.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        let dcp = dcp_mut(status)?;
        let prog = dcp
            .conf
            .as_ref()
            .ok_or_else(|| IfaceError::execution("No load image present"))?;
        // C++: Varnode *vn = dcp->readVarnode(s) — parse + resolve the varnode.
        let (loc, defsize, pc, uq) = parse_varnode(prog, s).map_err(IfaceError::parse)?;
        // The DynamicHash collision budget and the EquateSymbol's
        // getBase(1,TYPE_UNKNOWN) type are the two merged-tree boundaries
        // build_dynamic_symbol takes as parameters.
        let maxduplicates: u32 = kuna_decomp::kuna_dynamichashmax::MAX_DUPLICATES;
        let base1 = prog
            .arch()
            .types()
            .get_base(1, type_metatype::TYPE_UNKNOWN)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        let fd = dcp.fd.as_ref().expect("fd checked Some above");
        let vn = read_varnode(fd, &loc, defsize, &pc, uq)
            .map_err(IfaceError::execution)?
            .ok_or_else(|| IfaceError::execution("Requested varnode does not exist"))?;
        let v = fd
            .vbank()
            .get(vn)
            .ok_or_else(|| IfaceError::execution("Requested varnode does not exist"))?;
        if !v.is_constant() {
            return Err(IfaceError::execution("Can only force format on a constant"));
        }
        let mt = v.get_type().get_metatype();
        if mt != type_metatype::TYPE_INT
            && mt != type_metatype::TYPE_UINT
            && mt != type_metatype::TYPE_UNKNOWN
        {
            return Err(IfaceError::execution(
                "Can only force format on integer type constant",
            ));
        }
        let fd = dcp.fd.as_mut().expect("fd checked Some above");
        fd.build_dynamic_symbol(vn, maxduplicates, base1)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        let sym = fd
            .vn_high_equate_symbol(vn)
            .ok_or_else(|| IfaceError::execution("Unable to create symbol"))?;
        s.skip_ws();
        let format_string = s.read_token();
        let format: kuna_base::types::uint4 = match format_string.as_str() {
            "hex" => 1,
            "dec" => 2,
            "oct" => 3,
            "bin" => 4,
            "char" => 5,
            _ => {
                return Err(IfaceError::execution(format!(
                    "Unrecognized integer format: {format_string}"
                )))
            }
        };
        let scope_local = fd
            .get_scope_local_mut()
            .ok_or_else(|| IfaceError::execution("Function has no local scope"))?;
        scope_local.set_display_format(sym, format);
        scope_local.set_attribute(sym, varnode_flags::typelock);
        status.out("Successfully forced format display\n");
        Ok(())
    }
);

decomp_command!(
    /// (kuna) `force constant <addr> <format> [<value>]`: `force varnode` for
    /// the constant the instruction at `addr` reads, named without a p-code
    /// sequence number (`crate::kuna_constformat`).
    IfcForceConstant,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        if dcp_mut(status)?.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_ref().ok_or_else(|| IfaceError::execution("No load image present"))?;
        let (addr, _size) = parse_input_code_address(prog, s).map_err(IfaceError::parse)?;
        s.skip_ws();
        let format = s.read_token();
        s.skip_ws();
        let value = match s.read_token().as_str() {
            "" => None,
            token => Some(
                crate::kuna_constformat::parse_value(token)
                    .ok_or_else(|| IfaceError::parse("Bad constant value"))?,
            ),
        };
        let maxduplicates = kuna_decomp::kuna_dynamichashmax::MAX_DUPLICATES;
        let fd = dcp.fd.as_mut().expect("fd checked Some above");
        crate::kuna_constformat::apply(fd, prog.arch(), &addr, &format, value, maxduplicates)
            .map_err(IfaceError::execution)?;
        dcp.pending_format_checks.push((addr, format, value));
        status.out("Successfully forced format display\n");
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcForceDatatypeFormat`: `force datatype <datatype> <format>`
    /// (ifacedecomp.cc:1794).  Force the integer display format of a named type.
    IfcForceDatatypeFormat,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        s.skip_ws();
        let type_name = s.read_token();
        s.skip_ws();
        let format_string = s.read_token();
        // C++ `Datatype::encodeIntegerFormat`: hex|dec|oct|bin|char -> 1..5.
        let format: kuna_base::types::uint4 = match format_string.as_str() {
            "hex" => 1,
            "dec" => 2,
            "oct" => 3,
            "bin" => 4,
            "char" => 5,
            _ => {
                return Err(IfaceError::execution(format!(
                    "Unrecognized integer format: {format_string}"
                )))
            }
        };
        let dcp = dcp_mut(status)?;
        let prog = dcp
            .conf
            .as_mut()
            .ok_or_else(|| IfaceError::execution("No load image present"))?;
        let types = prog.arch().types();
        // C++ `dt = dcp->conf->types->findByName(typeName)`.
        let dt = types
            .find_by_name(&type_name)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?
            .ok_or_else(|| IfaceError::execution(format!("Unknown data-type: {type_name}")))?;
        // C++ `dcp->conf->types->setDisplayFormat(dt, format)`.
        types
            .set_display_format(&dt, format)
            .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        status.out("Successfully forced data-type display\n");
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcForcegoto`: `force goto <branchaddr> <targetaddr>`.
    IfcForcegoto,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("parse_machaddr + Override::insertForceGoto"))
    }
);

// --- override prototype / jumptable / flow (ifacedecomp.cc:1840-1953) ------

/// A console-side [`FuncProtoOverride`](kuna_decomp::overrides::FuncProtoOverride)
/// holding the parsed [`PrototypePieces`] for `override prototype <addr> <decl>`.
///
/// C++ wraps the pieces in a full `FuncProto` (`setInternal`/`setPieces`) and
/// stores it in the function's `Override`.  The W4 `applyPrototype` consume
/// (`FlowInfo::queryCall`) is still stubbed (LOSS-031 neighborhood), so this wrapper
/// only needs to round-trip the pieces; `encode`/`print_raw` (debug-only surfaces,
/// not exercised by the datatest corpus) are faithful stubs.
struct PiecesProtoOverride {
    pieces: kuna_decomp::fspec::PrototypePieces,
}

impl kuna_decomp::overrides::FuncProtoOverride for PiecesProtoOverride {
    fn set_override(&mut self, _val: bool) {
        // C++ FuncProto::setOverride sets a flag consumed by the (stubbed)
        // applyPrototype; the pieces carry no such flag, so this is a no-op until
        // the W4 FuncProto-backed override lands.
    }
    fn encode(&self, _encoder: &mut dyn kuna_base::marshal::Encoder) -> kuna_base::error::KunaResult<()> {
        // STUB(W4): FuncProto::encode of an override is a debug/save surface absent
        // from the datatest corpus.
        Err(kuna_base::error::KunaError::lowlevel(
            "kuna rust port: prototype-override encode needs the W4 FuncProto::encode",
        ))
    }
    fn print_raw(&self, s: &mut String) {
        // C++ FuncProto::printRaw uses the literal name "func"; render the pieces'
        // model name + arity for a faithful-enough debug line.
        s.push_str("func(");
        s.push_str(&self.pieces.intypes.len().to_string());
        s.push(')');
    }
    fn pieces(&self) -> Option<&kuna_decomp::fspec::PrototypePieces> {
        Some(&self.pieces)
    }
}

decomp_command!(
    /// C++ `IfcProtooverride`: `override prototype <addr> <declaration>`.
    ///
    /// Parse the call-point address and the prototype declaration, find the call
    /// site at that address, build a prototype override, and install it on the
    /// function's `Override` (C++ `dcp->fd->getOverride().insertProtoOverride`).
    IfcProtooverride,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        if dcp_mut(status)?.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_ref().expect("conf present when fd present");
        let (callpoint, _size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        let fd = dcp.fd.as_ref().expect("fd present");
        if !crate::kuna_callproto::has_call_at(fd, &callpoint) {
            return Err(IfaceError::execution(crate::kuna_callproto::NO_CALL));
        }
        // C++ parse_protopieces(pieces,s,dcp->conf) — the remainder of the line.
        s.skip_ws();
        let decl = s.rest().trim().to_string();
        let pieces = crate::kuna_callproto::parse(prog, &decl).map_err(IfaceError::execution)?;
        // C++ builds a FuncProto (setInternal + setPieces) and
        // insertProtoOverride(callpoint, newproto).  The W4 `applyPrototype` consume
        // (FlowInfo::queryCall) is still stubbed (LOSS-031 neighborhood), so the
        // override is stored but not yet applied at flow time; the command succeeds
        // (the script proceeds) exactly as C++.
        // The kuna console rebuilds the IR on `decompile`, dropping this fd's
        // Override; stash the (callpoint, pieces) by function name so the next
        // `decompile` re-seeds it onto the fresh Funcdata (the `flow`/`proto`
        // override precedent).
        let funcname = dcp.fd.as_ref().expect("fd present").get_display_name().to_string();
        dcp.pending_proto_overrides
            .entry(funcname)
            .or_default()
            .push((callpoint.clone(), pieces.clone()));
        let ov: Box<dyn kuna_decomp::overrides::FuncProtoOverride> =
            Box::new(PiecesProtoOverride { pieces });
        dcp.fd
            .as_mut()
            .expect("fd present")
            .get_override_mut()
            .insert_proto_override(callpoint, ov);
        dcp.conf.as_mut().expect("conf present").callwide_unavailable("call-site prototype override requires a new complete image proof");
        status.out("Successfully added override\n");
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcJumpOverride`: `override jumptable ...`.
    IfcJumpOverride,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_mut().ok_or_else(|| IfaceError::execution("No image loaded"))?;
        let (addr, targets) = crate::assertsyntax::jump_targets(&s.rest()).map_err(IfaceError::parse)?;
        let site = crate::assertions::data_addr(prog, addr).map_err(IfaceError::parse)?;
        if dcp.pending_flow_overrides.values().flatten().any(|(at, _)| *at == site) {
            return Err(IfaceError::execution(format!("a flow override is already stated at {addr:#x}")));
        }
        crate::jump_targets::install(prog, addr, &targets).map_err(IfaceError::execution)?;
        status.out("Successfully added override\n");
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcFlowOverride`: `override flow <addr> branch|call|callreturn|return`.
    IfcFlowOverride,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        // C++: if (dcp->fd==0) throw "No function selected".
        if dcp_mut(status)?.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_ref().expect("conf present when fd present");
        // C++ Address addr( parse_machaddr(s,discard,*dcp->conf->types) ).
        let (addr, _size) = parse_input_code_address(prog, s).map_err(IfaceError::parse)?;
        s.skip_ws();
        let token = s.read_token();
        if token.is_empty() {
            return Err(IfaceError::parse("Missing override type"));
        }
        // C++ type = Override::stringToType(token); if (type==NONE) "Bad override type".
        let type_ = kuna_decomp::overrides::Override::string_to_type(token.as_bytes());
        if type_ == kuna_decomp::overrides::flow_type::NONE {
            return Err(IfaceError::parse("Bad override type"));
        }
        crate::jump_targets::require_unstated(prog, &addr).map_err(IfaceError::execution)?;
        // (kuna) A `call` override on a `push <cont>; push <target>; ret` link
        // recovers ONE call of a chain built entirely out of them; the follower
        // then resumes at the continuation and meets the next link's `ret`,
        // which is still a return, so the rest of the body decompiles away.
        // Plant the same override on the links this one leads to
        // (`kuna_retcallchain`), which is what the caller asked for and the only
        // way it can even see they exist.
        let entry = dcp.fd.as_ref().expect("fd present").get_address().clone();
        let prog = dcp.conf.as_ref().expect("conf present when fd present");
        let chained = if type_ == kuna_decomp::overrides::flow_type::CALL
            || type_ == kuna_decomp::overrides::flow_type::CALL_RETURN
        {
            crate::kuna_retcallchain::kuna_chain_sites(
                prog.arch().translate(),
                &entry,
                &addr,
                crate::kuna_retcallchain::CHAIN_MAX_SITES,
                crate::kuna_retcallchain::CHAIN_MAX_INSNS,
            )
        } else {
            Vec::new()
        };
        // C++ dcp->fd->getOverride().insertFlowOverride(addr,type).
        let fname = dcp.fd.as_ref().expect("fd present").get_name().to_string();
        for site in std::iter::once(addr.clone()).chain(chained.iter().cloned()) {
            dcp.fd
                .as_mut()
                .expect("fd present")
                .get_override_mut()
                .insert_flow_override(site.clone(), type_);
            // Stash by function name so the override survives the IR rebuild on
            // `load function`/`decompile` (the kuna console rebuilds the Funcdata).
            dcp.pending_flow_overrides.entry(fname.clone()).or_default().push((site, type_));
        }
        dcp.conf.as_mut().expect("conf present").callwide_unavailable("flow override requires a new complete image proof");
        status.out("Successfully added override\n");
        if !chained.is_empty() {
            status.out(&format!(
                "Extended it along the ret-call chain to {}\n",
                crate::kuna_retcallchain::kuna_render_sites(&chained)
            ));
        }
        Ok(())
    }
);

decomp_command!(
    /// (kuna) `override indirect <callsite> <name|address>`: the indirect call
    /// at `<callsite>` goes to that function ([`crate::kuna_calleeoverride`]).
    /// Not a C++ command, so [`crate::kuna_console::register_kuna_commands`]
    /// registers it.
    IfcOverrideIndirect,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        let Some(fd) = dcp.fd.as_ref() else {
            return Err(IfaceError::execution("No function selected"));
        };
        let entry = fd.get_address().clone();
        let fname = fd.get_name().to_string();
        let prog = dcp.conf.as_mut().expect("conf present when fd present");
        let (site, _size) = parse_input_code_address(prog, s).map_err(IfaceError::parse)?;
        s.skip_ws();
        let callee = s.read_token();
        if callee.is_empty() {
            return Err(IfaceError::parse("Missing callee"));
        }
        crate::kuna_calleeoverride::plant(prog, &entry, &site, &callee)
            .map_err(IfaceError::execution)?;
        prog.callwide_unavailable("indirect-call override requires a new complete image proof");
        dcp.pending_callee_overrides.entry(fname).or_default().push((site, callee));
        status.out("Successfully added override\n");
        Ok(())
    }
);

// --- deadcode delay (ifacedecomp.cc:1962) ----------------------------------

decomp_command!(
    /// C++ `IfcDeadcodedelay`: `deadcode delay <space> <delay>`.
    IfcDeadcodedelay,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        let name = s.read_token();
        let delay: int4 = s.read_token().parse().unwrap_or(-1);
        let prog = dcp.conf.as_mut().ok_or_else(|| IfaceError::execution("No image loaded"))?;
        let manage = prog.arch().manage();
        let spc = manage
            .get_space_by_name(&name)
            .cloned()
            .ok_or_else(|| IfaceError::parse(format!("Bad space: {name}")))?;
        if delay == -1 {
            return Err(IfaceError::parse("Need delay integer"));
        }
        if dcp.fd.is_some() {
            return Err(engine_unavailable("per-function deadcode delay across the console IR rebuild"));
        }
        manage.set_deadcode_delay(&spc, delay);
        status.out("Successfully overrided deadcode delay for all functions\n");
        Ok(())
    }
);

// --- global add / remove / spaces / registers (ifacedecomp.cc:1993-2046) ---

/// The `[first, last]` (inclusive) global-scope range a `global add`/`global
/// remove` names, parsed the way C++ `IfcGlobalAdd` does: `parse_machaddr`, then
/// `Range(space, first, first+size-1)`.
fn parse_global_range(
    status: &mut IfaceStatus,
    s: &mut CommandStream,
) -> IfaceResult<(std::rc::Rc<kuna_base::space::AddrSpace>, uintb, uintb)> {
    {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No image loaded"));
        }
    }
    let dcp = dcp_mut(status)?;
    let prog = dcp.conf.as_mut().expect("conf checked non-None above");
    let (addr, size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
    if size <= 0 {
        return Err(IfaceError::execution("Must specify a size"));
    }
    let space = addr
        .get_space()
        .cloned()
        .ok_or_else(|| IfaceError::execution("Invalid address space"))?;
    let first = addr.get_offset();
    Ok((space, first, first.wrapping_add(size as uintb).wrapping_sub(1)))
}

decomp_command!(
    /// C++ `IfcGlobalAdd`: `global add <addr+size>` —
    /// `symboltab->addRange(getGlobalScope(), space, first, last)`.
    ///
    /// Note for a caller reaching for this: on every stock cspec the `<global>`
    /// tag already claims the whole default data space (`<range space="ram"/>`),
    /// so on a normal ELF the range is global before this runs and adding it
    /// changes nothing.  It is the undo of `global remove`, and the lever for a
    /// space the cspec does NOT claim.
    IfcGlobalAdd,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let (space, first, last) = parse_global_range(status, s)?;
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        let scope = prog
            .arch()
            .symboltab
            .get_global_scope()
            .ok_or_else(|| IfaceError::execution("No global scope"))?;
        prog.arch_mut().symboltab.add_range(scope, space, first, last);
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcGlobalRemove`: `global remove <addr+size>` —
    /// `symboltab->removeRange(getGlobalScope(), space, first, last)`.
    IfcGlobalRemove,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let (space, first, last) = parse_global_range(status, s)?;
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        let scope = prog
            .arch()
            .symboltab
            .get_global_scope()
            .ok_or_else(|| IfaceError::execution("No global scope"))?;
        prog.arch_mut().symboltab.remove_range(scope, space, first, last);
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcGlobalify`: `global spaces`.
    IfcGlobalify,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image present"));
        }
        Err(engine_unavailable("Architecture::globalify (whole-space globals)"))
    }
);

decomp_command!(
    /// C++ `IfcGlobalRegisters`: `global registers`.
    IfcGlobalRegisters,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image present"));
        }
        Err(engine_unavailable("Architecture register-global mapping"))
    }
);

// --- graph dataflow / controlflow / dom (ifacedecomp.cc:2509-2588) ---------

decomp_command!(
    /// C++ `IfcGraphDataflow`: `graph dataflow <filename>`.
    IfcGraphDataflow,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("dump_dataflow_graph (graph.cc)"))
    }
);

decomp_command!(
    /// C++ `IfcGraphControlflow`: `graph controlflow <filename>`.
    IfcGraphControlflow,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("dump_controlflow_graph (graph.cc)"))
    }
);

decomp_command!(
    /// C++ `IfcGraphDom`: `graph dom <filename>`.
    IfcGraphDom,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("dump_dom_graph (graph.cc)"))
    }
);

// --- produce C / prototypes (ifacedecomp.cc:2360, 2412) --------------------

decomp_command!(
    /// C++ `IfcProduceC`: `produce C <filename>`.
    IfcProduceC,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let _dcp = dcp_mut(status)?;
        s.skip_ws();
        let name = s.read_token();
        if name.is_empty() {
            return Err(IfaceError::parse("Need file name to write to"));
        }
        Err(engine_unavailable("iterateFunctionsAddrOrder + PrintLanguage::docFunction"))
    }
);

decomp_command!(
    /// C++ `IfcProducePrototypes`: `produce prototypes`.
    IfcProducePrototypes,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image"));
        }
        if !dcp.cgraph_allocated {
            return Err(IfaceError::execution("Callgraph has not been built"));
        }
        Err(engine_unavailable("iterateFunctionsLeafOrder (prototype distinguishing)"))
    }
);

// --- print inputs / inputs all (ifacedecomp.cc:2240, 2253) -----------------

decomp_command!(
    /// C++ `IfcPrintInputs`: `print inputs`.
    IfcPrintInputs,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("IfcPrintInputs::print (function-input report)"))
    }
);

decomp_command!(
    /// C++ `IfcPrintInputsAll`: `print inputs all`.
    IfcPrintInputsAll,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image present"));
        }
        Err(engine_unavailable("iterateFunctionsAddrOrder (inputs report)"))
    }
);

// --- prototype lock / unlock (ifacedecomp.cc:2286, 2301) -------------------

decomp_command!(
    /// C++ `IfcLockPrototype`: `prototype lock`.
    IfcLockPrototype,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("FuncProto::setInputLock/setOutputLock"))
    }
);

decomp_command!(
    /// C++ `IfcUnlockPrototype`: `prototype unlock`.
    IfcUnlockPrototype,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("FuncProto::setInputLock/setOutputLock (clear)"))
    }
);

// --- print localrange / map (ifacedecomp.cc:2316, 2330) --------------------

decomp_command!(
    /// C++ `IfcPrintLocalrange`: `print localrange`.
    IfcPrintLocalrange,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("Funcdata::printLocalRange"))
    }
);

decomp_command!(
    /// C++ `IfcPrintMap`: `print map [<name>]`.
    IfcPrintMap,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let _name = s.read_token();
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image"));
        }
        Err(engine_unavailable("Scope::printBounds/printEntries"))
    }
);

// --- comment instruction (ifacedecomp.cc:2589) -----------------------------

decomp_command!(
    /// C++ `IfcCommentInstr`: `comment instruction <addr> <text>`.
    IfcCommentInstr,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        {
            let dcp = dcp_mut(status)?;
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("Decompile action not loaded"));
            }
            if dcp.fd.is_none() {
                return Err(IfaceError::execution("No function selected"));
            }
        }
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_ref().expect("conf checked non-None above");
        let (addr, _size) = parse_input_code_address(prog, s).map_err(IfaceError::parse)?;
        // C++ skips ws then reads char-by-char to EOL as the comment body.
        s.skip_ws();
        let comment = s.rest();
        let func_addr = dcp.fd.as_ref().expect("fd checked non-None above").get_address().clone();
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        let arch = prog.arch_mut();
        let ctype = arch.print().instruction_comment_flags();
        arch.commentdb.add_comment(ctype, &func_addr, &addr, &comment);
        Ok(())
    }
);

// --- count pcode / actionstats / reset actionstats (ifacedecomp.cc) --------

decomp_command!(
    /// C++ `IfcCountPcode`: `count pcode`, the selected function's live ops.
    /// (kuna) A second line counts every op the function created since its IR
    /// was last cleared, dead ones included: the size of its op arena. Both go
    /// to the bulk stream, as the print commands do, so a datatest sees them.
    IfcCountPcode,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        let Some(fd) = dcp.fd.as_ref() else {
            return Err(IfaceError::execution("No function selected"));
        };
        let (alive, created) = (fd.obank().num_alive(), fd.obank().get_uniq_id());
        status.file_out(&format!("Count - pcode = {alive}\nCount - created = {created}\n"));
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcPrintActionstats`: `print actionstats`.
    IfcPrintActionstats,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("Image not loaded"));
        }
        Err(engine_unavailable("ActionDatabase::getCurrent()->printStatistics"))
    }
);

decomp_command!(
    /// C++ `IfcResetActionstats`: `reset actionstats`.
    IfcResetActionstats,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("Image not loaded"));
        }
        Err(engine_unavailable("ActionDatabase::getCurrent()->resetStats"))
    }
);

// --- duplicate hash (ifacedecomp.cc:2679) ----------------------------------

decomp_command!(
    /// C++ `IfcDuplicateHash`: `duplicate hash`.
    IfcDuplicateHash,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image"));
        }
        Err(engine_unavailable("IfcDuplicateHash::check (DynamicHash walk)"))
    }
);

// --- callgraph build / build quick / dump / load / list --------------------

decomp_command!(
    /// C++ `IfcCallGraphBuild`: `callgraph build`.
    IfcCallGraphBuild,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("Image not loaded"));
        }
        Err(engine_unavailable("CallGraph build (callgraph.cc)"))
    }
);

decomp_command!(
    /// C++ `IfcCallGraphBuildQuick`: `callgraph build quick`.
    IfcCallGraphBuildQuick,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("Image not loaded"));
        }
        Err(engine_unavailable("CallGraph build (quick) (callgraph.cc)"))
    }
);

decomp_command!(
    /// C++ `IfcCallGraphDump`: `callgraph dump <filename>`.
    IfcCallGraphDump,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if !dcp.cgraph_allocated {
            return Err(IfaceError::execution("No callgraph present"));
        }
        Err(engine_unavailable("CallGraph::encode (callgraph.cc)"))
    }
);

decomp_command!(
    /// C++ `IfcCallGraphLoad`: `callgraph load <filename>`.
    IfcCallGraphLoad,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("Decompile action not loaded"));
        }
        if dcp.cgraph_allocated {
            return Err(IfaceError::execution("Callgraph already loaded"));
        }
        Err(engine_unavailable("CallGraph::decoder (callgraph.cc)"))
    }
);

decomp_command!(
    /// C++ `IfcCallGraphList`: `callgraph list`.
    IfcCallGraphList,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if !dcp.cgraph_allocated {
            return Err(IfaceError::execution("No callgraph present"));
        }
        Err(engine_unavailable("CallGraph leaf walk (callgraph.cc)"))
    }
);

// --- fixup call / callother / apply (ifacedecomp.cc) -----------------------

decomp_command!(
    /// C++ `IfcCallFixup`: `fixup call ...`.
    IfcCallFixup,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let _dcp = dcp_mut(status)?;
        Err(engine_unavailable("PcodeInjectLibrary::manualCallFixup"))
    }
);

decomp_command!(
    /// C++ `IfcCallOtherFixup`: `fixup callother ...`.
    IfcCallOtherFixup,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let _dcp = dcp_mut(status)?;
        Err(engine_unavailable("PcodeInjectLibrary::manualCallOtherFixup"))
    }
);

decomp_command!(
    /// C++ `IfcFixupApply`: `fixup apply <fixup> <function>`.
    ///
    /// Resolve the call-fixup by name (`getPayloadId(CALLFIXUP_TYPE,fixup)`) and the
    /// function symbol by name, then set the fixup as the function's inject id (C++
    /// `fd->getFuncProto().setInjectId(injectid)`).  The cspec `<callfixup>` elements
    /// are decoded into `pcodeinjectlib` at bootstrap (`Architecture::decode_call_fixups`).
    IfcFixupApply,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image present"));
        }
        s.skip_ws();
        if s.eof() {
            return Err(IfaceError::parse("Missing fixup name"));
        }
        let fixup_name = s.read_token();
        s.skip_ws();
        if s.eof() {
            return Err(IfaceError::parse("Missing function name"));
        }
        let func_name = s.read_token();

        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        let injectid = prog
            .arch()
            .pcodeinjectlib
            .base
            .get_payload_id(kuna_decomp::pcodeinject::CALLFIXUP_TYPE, fixup_name.as_bytes());
        if injectid < 0 {
            return Err(IfaceError::execution(format!("Unknown fixup: {fixup_name}")));
        }
        // C++ resolveScopeFromSymbolName + queryFunction; "Unknown function name" if
        // no function symbol matches.  query_global_function folds both into the
        // single resolution the loader-symbol table backs.
        let sid = prog
            .arch()
            .query_global_function(&func_name)
            .map_err(|_| IfaceError::execution(format!("Unknown function name: {func_name}")))?;
        // C++ fd->getFuncProto().setInjectId(injectid).
        prog.arch_mut().symboltab.set_function_inject_id(sid, injectid);
        prog.callwide_unavailable("explicit callfixup changes the decoded call effects");
        status.out("Successfully applied callfixup\n");
        Ok(())
    }
);

// --- byte overlay (kuna) ---------------------------------------------------

decomp_command!(
    /// (kuna) `override bytes <addr> <hex>`: the bytes mapped at `<addr>` are
    /// `<hex>`, whatever the image file holds there.  Not a C++ command, so it is
    /// registered by [`crate::kuna_console::register_kuna_commands`] rather than
    /// here — `CPP_REGISTER_ORDER` is a transcription of upstream's own list.
    ///
    /// The statement a static loader cannot derive.  A stage-1 unpacker's output
    /// exists only once that stage has run, so an agent that has recovered the
    /// plaintext otherwise has to patch a copy of the executable outside kuna and
    /// re-load it (`docs/re-needs/byte-overlay-assertion-recovered.md`).  The
    /// overlay lives in the load image, so nothing is written to disk, and it
    /// must be stated before `read symbols` — every later read of those addresses
    /// serves it, and no read is taken twice.
    IfcOverrideBytes,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        {
            let dcp = dcp_mut(status)?;
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("No load image present"));
            }
        }
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        let (addr, _size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        s.skip_ws();
        if s.eof() {
            return Err(IfaceError::parse("Missing bytes"));
        }
        let data = crate::assertions::parse_hex_bytes(&s.read_token())
            .map_err(IfaceError::parse)?;
        let loader_rc = prog.arch().translate().loader_rc();
        {
            let mut loader = loader_rc
                .try_borrow_mut()
                .map_err(|_| IfaceError::execution("The load image is already borrowed"))?;
            loader
                .kuna_overlay_bytes(&addr, &data)
                .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        }
        prog.note_materialized_bytes(&addr, data.len());
        let mut line = format!("Successfully overlaid {} bytes at ", data.len());
        addr.print_raw(&mut line).map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        line.push('\n');
        status.out(&line);
        Ok(())
    }
);

decomp_command!(
    /// (kuna) `map import <slot> <name>`: the pointer word at `<slot>` holds the
    /// address of the external function `<name>`
    /// ([`ConsoleProgram::declare_import`]). Not a C++ command, so
    /// [`crate::kuna_console::register_kuna_commands`] registers it.
    IfcMapImport,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        let Some(prog) = dcp.conf.as_mut() else {
            return Err(IfaceError::execution("No binary loaded"));
        };
        let (slot, _size) = parse_machaddr(prog, s, false).map_err(IfaceError::parse)?;
        s.skip_ws();
        let name = s.read_token();
        if name.is_empty() {
            return Err(IfaceError::parse("Missing import name"));
        }
        prog.declare_import(slot, &name).map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        status.out(&format!("Successfully mapped import {name}\n"));
        Ok(())
    }
);

decomp_command!(
    /// Import a symbolic mask for one memory-mapped register.
    IfcMmioMask,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let directive = crate::assertsyntax::parse_directive(&format!("mmio-mask {}", s.rest()))
            .map_err(IfaceError::parse)?;
        let prog = dcp_mut(status)?.conf.as_mut()
            .ok_or_else(|| IfaceError::execution("No load image present"))?;
        crate::assertions::apply_one_program_scoped(prog, 0, &directive.body)
            .map_err(IfaceError::execution)
    }
);

// --- volatile / readonly (ifacedecomp.cc) ----------------------------------

decomp_command!(
    /// C++ `IfcVolatile`: `volatile [space,offset,size]`.
    IfcVolatile,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        mark_property_range(status, s, property_flag::volatil, "Successfully marked range as volatile")
    }
);

decomp_command!(
    /// C++ `IfcReadonly`: `readonly [space,offset,size]`.
    IfcReadonly,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        mark_property_range(status, s, property_flag::readonly, "Successfully marked range as readonly")
    }
);

// --- pointer setting / prefersplit (ifacedecomp.cc) ------------------------

decomp_command!(
    /// C++ `IfcPointerSetting`: `pointer setting <name> <basetype> offset <val>`
    /// (relative pointer) or `pointer setting <name> <basetype> space <spc>`
    /// (space-attributed pointer).  Ported from `ifacedecomp.cc:3051-3099`.
    IfcPointerSetting,
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        {
            let dcp = dcp_mut(status)?;
            if dcp.conf.is_none() {
                return Err(IfaceError::execution("No load image present"));
            }
        }
        // C++ parse: name, base-type, then the setting keyword, each guarded on
        // eof for the "Missing ..." parse errors.
        s.skip_ws();
        if s.eof() {
            return Err(IfaceError::parse("Missing name"));
        }
        let type_name = s.read_token();
        s.skip_ws();
        if s.eof() {
            return Err(IfaceError::parse("Missing base-type"));
        }
        let base_type = s.read_token();
        s.skip_ws();
        if s.eof() {
            return Err(IfaceError::parse("Missing setting"));
        }
        let setting = s.read_token();
        use kuna_decomp::dtype::type_metatype;
        let dcp = dcp_mut(status)?;
        let prog = dcp.conf.as_mut().expect("conf checked non-None above");
        if setting == "offset" {
            // s.unsetf(dec|hex|oct); s >> off; if (off <= 0) throw "Missing offset".
            s.skip_ws();
            let off_tok = s.read_token();
            let off_val = parse_userbase_u64(&off_tok);
            let off = match off_val {
                Some(v) if v >= 1 && v <= int4::MAX as u64 => v as int4,
                _ => return Err(IfaceError::parse("Missing offset")),
            };
            // bt = types->findByName(baseType); must be a TYPE_STRUCT.
            let bt = prog
                .arch()
                .types()
                .find_by_name(&base_type)
                .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
            let bt = match bt {
                Some(t) if t.get_metatype() == type_metatype::TYPE_STRUCT => t,
                _ => return Err(IfaceError::parse("Base-type must be a structure")),
            };
            let ptrto = prog
                .arch()
                .types()
                .get_ptr_to_from_parent(std::rc::Rc::clone(&bt), off)
                .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
            // spc = conf->getDefaultDataSpace(); then getTypePointerRel(6-arg).
            let spc = prog
                .arch()
                .manage()
                .get_default_data_space()
                .cloned()
                .ok_or_else(|| IfaceError::execution("No default data space"))?;
            let addr_size = spc.get_addr_size() as int4;
            let word_size = spc.get_word_size() as int4;
            prog.arch()
                .types()
                .get_type_pointer_rel_full(addr_size, bt, ptrto, word_size, off, &type_name)
                .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        } else if setting == "space" {
            // s >> spaceName; if empty throw "Missing name of address space".
            s.skip_ws();
            let space_name = s.read_token();
            if space_name.is_empty() {
                return Err(IfaceError::parse("Missing name of address space"));
            }
            // ptrTo = types->findByName(baseType); throw if unknown.
            let ptr_to = prog
                .arch()
                .types()
                .find_by_name(&base_type)
                .map_err(|e| IfaceError::execution(e.explain().to_string()))?
                .ok_or_else(|| {
                    IfaceError::parse(format!("Unknown base data-type: {base_type}"))
                })?;
            // spc = conf->getSpaceByName(spaceName); throw if unknown.
            let spc = prog
                .arch()
                .manage()
                .get_space_by_name(&space_name)
                .cloned()
                .ok_or_else(|| IfaceError::parse(format!("Unknown space: {space_name}")))?;
            prog.arch()
                .types()
                .get_type_pointer_with_space(ptr_to, spc, &type_name)
                .map_err(|e| IfaceError::execution(e.explain().to_string()))?;
        } else {
            return Err(IfaceError::parse(format!("Unknown pointer setting: {setting}")));
        }
        status.out(&format!("Successfully created pointer: {type_name}\n"));
        Ok(())
    }
);

decomp_command!(
    /// C++ `IfcPreferSplit`: `prefersplit <addr+size> <splitsize>`.
    IfcPreferSplit,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image present"));
        }
        Err(engine_unavailable("parse_machaddr + Architecture::splitrecords"))
    }
);

// --- structure blocks / analyze range (ifacedecomp.cc) ---------------------

decomp_command!(
    /// C++ `IfcStructureBlocks`: `structure blocks <infile> <outfile>`.
    IfcStructureBlocks,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image present"));
        }
        Err(engine_unavailable("BlockGraph structuring (blockaction.cc)"))
    }
);

decomp_command!(
    /// C++ `IfcAnalyzeRange`: `analyze range <varnode>`.
    IfcAnalyzeRange,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("No load image present"));
        }
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        Err(engine_unavailable("ValueSetSolver range analysis"))
    }
);

// --- load test file / list test commands / execute test command ------------

decomp_command!(
    /// C++ `IfcLoadTestFile`: `load test file <filename>`.
    IfcLoadTestFile,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let _dcp = dcp_mut(status)?;
        Err(engine_unavailable("FunctionTestCollection::loadTest (testfunction.cc)"))
    }
);

decomp_command!(
    /// C++ `IfcListTestCommands`: `list test commands`.
    IfcListTestCommands,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if !dcp.test_collection_present {
            return Err(IfaceError::execution("No test file is loaded"));
        }
        Err(engine_unavailable("FunctionTestCollection command listing"))
    }
);

decomp_command!(
    /// C++ `IfcExecuteTestCommand`: `execute test command <i>`.
    IfcExecuteTestCommand,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if !dcp.test_collection_present {
            return Err(IfaceError::execution("No test file is loaded"));
        }
        Err(engine_unavailable("FunctionTestCollection command run"))
    }
);

// --- continue (ifacedecomp.cc:2475) ----------------------------------------

decomp_command!(
    /// C++ `IfcContinue`: `continue` — resume a broken decompilation.
    IfcContinue,
    fn execute(&self, status: &mut IfaceStatus, _s: &mut CommandStream) -> IfaceResult<()> {
        let dcp = dcp_mut(status)?;
        if dcp.conf.is_none() {
            return Err(IfaceError::execution("Decompile action not loaded"));
        }
        if dcp.fd.is_none() {
            return Err(IfaceError::execution("No function selected"));
        }
        // C++ then checks the action status (status_start -> "Decompilation has
        // not been started", status_end -> "Decompilation is already complete")
        // before perform().
        Err(engine_unavailable("ActionDatabase::getCurrent()->perform (continue)"))
    }
);

// ===========================================================================
// Registration — IfaceDecompCapability::registerCommands (ifacedecomp.cc:34).
//
// The token sequences are byte-identical to C++; this is the prefix-expansion
// surface the datatests rely on.  The "base" module commands (quit, history,
// openfile, closefile, echo) are ported in interface.rs and registered here
// exactly where C++ registers them.
// ===========================================================================

/// C++ `IfaceDecompCapability::registerCommands(IfaceStatus *status)`
/// (`ifacedecomp.cc:34`): register every decompiler console command, plus the
/// "base" module commands the console shares.
///
/// `OPACTION_DEBUG`/`CPUI_RULECOMPILE`/`TYPEPROP_DEBUG`-gated commands are
/// compiled out of the kuna build (those macros are never defined here), exactly
/// as in C++, so they are not registered.
pub fn register_decomp_commands(status: &mut IfaceStatus) {
    use crate::interface::{
        IfcClosefile, IfcEcho, IfcHistory, IfcOpenfile, IfcOpenfileAppend, IfcQuit,
    };

    // The base module commands (interface.cc) — registered first, exactly as
    // ifacedecomp.cc:37-45.  IfcComment carries the "decompile" module-data
    // builder; "//" is the first decompiler command registered, so the shared
    // IfaceDecompData is created here.
    status.register_com(Box::new(IfcComment), &["//"]);
    status.register_com(Box::new(IfcComment), &["#"]);
    status.register_com(Box::new(IfcComment), &["%"]);
    status.register_com(Box::new(IfcQuit), &["quit"]);
    status.register_com(Box::new(IfcHistory), &["history"]);
    status.register_com(Box::new(IfcOpenfile), &["openfile", "write"]);
    status.register_com(Box::new(IfcOpenfileAppend), &["openfile", "append"]);
    status.register_com(Box::new(IfcClosefile), &["closefile"]);
    status.register_com(Box::new(IfcEcho), &["echo"]);

    // The decompiler module commands (ifacedecomp.cc:47-142).  `source` is a
    // console-only command (consolemain.cc) registered there in C++; the kuna
    // console binary registers it where it owns the source-script reader.
    status.register_com(Box::new(IfcOption), &["option"]);
    status.register_com(Box::new(IfcParseFile), &["parse", "file"]);
    status.register_com(Box::new(IfcParseLine), &["parse", "line"]);
    status.register_com(Box::new(IfcAdjustVma), &["adjust", "vma"]);
    status.register_com(Box::new(IfcFuncload), &["load", "function"]);
    status.register_com(Box::new(IfcAddrrangeLoad), &["load", "addr"]);
    status.register_com(Box::new(IfcReadSymbols), &["read", "symbols"]);
    status.register_com(Box::new(IfcCleararch), &["clear", "architecture"]);
    status.register_com(Box::new(IfcMapaddress), &["map", "address"]);
    status.register_com(Box::new(IfcMaphash), &["map", "hash"]);
    status.register_com(Box::new(IfcMapParam), &["map", "param"]);
    status.register_com(Box::new(IfcMapReturn), &["map", "return"]);
    status.register_com(Box::new(IfcMapfunction), &["map", "function"]);
    status.register_com(Box::new(IfcMapexternalref), &["map", "externalref"]);
    status.register_com(Box::new(IfcMaplabel), &["map", "label"]);
    status.register_com(Box::new(IfcMapconvert), &["map", "convert"]);
    status.register_com(Box::new(IfcMapunionfacet), &["map", "unionfacet"]);
    status.register_com(Box::new(IfcPrintdisasm), &["disassemble"]);
    status.register_com(Box::new(IfcDecompile), &["decompile"]);
    status.register_com(Box::new(IfcDump), &["dump"]);
    status.register_com(Box::new(IfcDumpbinary), &["binary"]);
    status.register_com(Box::new(IfcForcegoto), &["force", "goto"]);
    status.register_com(Box::new(IfcForceFormat), &["force", "varnode"]);
    status.register_com(Box::new(IfcForceConstant), &["force", "constant"]);
    status.register_com(Box::new(IfcForceDatatypeFormat), &["force", "datatype"]);
    status.register_com(Box::new(IfcProtooverride), &["override", "prototype"]);
    status.register_com(Box::new(IfcJumpOverride), &["override", "jumptable"]);
    status.register_com(Box::new(IfcFlowOverride), &["override", "flow"]);
    status.register_com(Box::new(IfcDeadcodedelay), &["deadcode", "delay"]);
    status.register_com(Box::new(IfcGlobalAdd), &["global", "add"]);
    status.register_com(Box::new(IfcGlobalRemove), &["global", "remove"]);
    status.register_com(Box::new(IfcGlobalify), &["global", "spaces"]);
    status.register_com(Box::new(IfcGlobalRegisters), &["global", "registers"]);
    status.register_com(Box::new(IfcGraphDataflow), &["graph", "dataflow"]);
    status.register_com(Box::new(IfcGraphControlflow), &["graph", "controlflow"]);
    status.register_com(Box::new(IfcGraphDom), &["graph", "dom"]);
    status.register_com(Box::new(IfcPrintLanguage), &["print", "language"]);
    status.register_com(Box::new(IfcPrintCStruct), &["print", "C"]);
    status.register_com(Box::new(IfcPrintCFlat), &["print", "C", "flat"]);
    status.register_com(Box::new(IfcPrintCGlobals), &["print", "C", "globals"]);
    status.register_com(Box::new(IfcPrintCTypes), &["print", "C", "types"]);
    status.register_com(Box::new(IfcPrintCXml), &["print", "C", "xml"]);
    status.register_com(Box::new(IfcPrintParamMeasures), &["print", "parammeasures"]);
    status.register_com(Box::new(IfcProduceC), &["produce", "C"]);
    status.register_com(Box::new(IfcProducePrototypes), &["produce", "prototypes"]);
    status.register_com(Box::new(IfcPrintRaw), &["print", "raw"]);
    status.register_com(Box::new(IfcPrintStackObjects), &["print", "stack", "objects"]);
    status.register_com(Box::new(IfcPrintInputs), &["print", "inputs"]);
    status.register_com(Box::new(IfcPrintInputsAll), &["print", "inputs", "all"]);
    status.register_com(Box::new(IfcListaction), &["list", "action"]);
    status.register_com(Box::new(IfcListOverride), &["list", "override"]);
    status.register_com(Box::new(IfcListprototypes), &["list", "prototypes"]);
    status.register_com(Box::new(IfcSetcontextrange), &["set", "context"]);
    status.register_com(Box::new(IfcSettrackedrange), &["set", "track"]);
    status.register_com(Box::new(IfcBreakstart), &["break", "start"]);
    status.register_com(Box::new(IfcBreakaction), &["break", "action"]);
    status.register_com(Box::new(IfcPrintSpaces), &["print", "spaces"]);
    status.register_com(Box::new(IfcPrintHigh), &["print", "high"]);
    status.register_com(Box::new(IfcPrintTree), &["print", "tree", "varnode"]);
    status.register_com(Box::new(IfcPrintBlocktree), &["print", "tree", "block"]);
    status.register_com(Box::new(IfcPrintLocalrange), &["print", "localrange"]);
    status.register_com(Box::new(IfcPrintMap), &["print", "map"]);
    status.register_com(Box::new(IfcPrintVarnode), &["print", "varnode"]);
    status.register_com(Box::new(IfcPrintCover), &["print", "cover", "high"]);
    status.register_com(Box::new(IfcVarnodeCover), &["print", "cover", "varnode"]);
    status.register_com(Box::new(IfcVarnodehighCover), &["print", "cover", "varnodehigh"]);
    status.register_com(Box::new(IfcPrintExtrapop), &["print", "extrapop"]);
    status.register_com(Box::new(IfcPrintActionstats), &["print", "actionstats"]);
    status.register_com(Box::new(IfcResetActionstats), &["reset", "actionstats"]);
    status.register_com(Box::new(IfcCountPcode), &["count", "pcode"]);
    status.register_com(Box::new(IfcTypeVarnode), &["type", "varnode"]);
    status.register_com(Box::new(IfcNameVarnode), &["name", "varnode"]);
    status.register_com(Box::new(IfcRename), &["rename"]);
    status.register_com(Box::new(IfcRetype), &["retype"]);
    status.register_com(Box::new(IfcRemove), &["remove"]);
    status.register_com(Box::new(IfcIsolate), &["isolate"]);
    status.register_com(Box::new(IfcLockPrototype), &["prototype", "lock"]);
    status.register_com(Box::new(IfcUnlockPrototype), &["prototype", "unlock"]);
    status.register_com(Box::new(IfcCommentInstr), &["comment", "instruction"]);
    status.register_com(Box::new(IfcDuplicateHash), &["duplicate", "hash"]);
    status.register_com(Box::new(IfcCallGraphBuild), &["callgraph", "build"]);
    status.register_com(Box::new(IfcCallGraphBuildQuick), &["callgraph", "build", "quick"]);
    status.register_com(Box::new(IfcCallGraphDump), &["callgraph", "dump"]);
    status.register_com(Box::new(IfcCallGraphLoad), &["callgraph", "load"]);
    status.register_com(Box::new(IfcCallGraphList), &["callgraph", "list"]);
    status.register_com(Box::new(IfcCallFixup), &["fixup", "call"]);
    status.register_com(Box::new(IfcCallOtherFixup), &["fixup", "callother"]);
    status.register_com(Box::new(IfcFixupApply), &["fixup", "apply"]);
    status.register_com(Box::new(IfcVolatile), &["volatile"]);
    status.register_com(Box::new(IfcReadonly), &["readonly"]);
    status.register_com(Box::new(IfcPointerSetting), &["pointer", "setting"]);
    status.register_com(Box::new(IfcPreferSplit), &["prefersplit"]);
    status.register_com(Box::new(IfcStructureBlocks), &["structure", "blocks"]);
    status.register_com(Box::new(IfcAnalyzeRange), &["analyze", "range"]);
    status.register_com(Box::new(IfcLoadTestFile), &["load", "test", "file"]);
    status.register_com(Box::new(IfcListTestCommands), &["list", "test", "commands"]);
    status.register_com(Box::new(IfcExecuteTestCommand), &["execute", "test", "command"]);
    status.register_com(Box::new(IfcContinue), &["continue"]);
}

/// Register the console-only commands C++ `consolemain.cc` adds on top of
/// [`register_decomp_commands`] (the extra `main()` registrations:
/// `load file`/`addpath`/`save`/`restore`).
///
/// Only `load file` is wired in the kuna port (the engine-backed image load);
/// `addpath`/`save`/`restore` reach the spec-path globals / `Architecture::encode`
/// / `restoreXml` marshaling, which are later port items, so they are not
/// registered here (an unregistered token surfaces "ERROR: Invalid command",
/// matching a console where the command was never added).
pub fn register_console_commands(status: &mut IfaceStatus) {
    status.register_com(Box::new(IfcLoadFile), &["load", "file"]);
    status.register_com(Box::new(IfcLoadRaw), &["load", "raw"]);
}

// ===========================================================================
// execute / mainloop (ifacedecomp.cc, the console driver).
// ===========================================================================

/// C++ free function `execute(IfaceStatus *status,IfaceDecompData *dcp)`
/// (`ifacedecomp.cc`): run one command line, mapping any thrown exception to its
/// console prefix.
///
/// The exception→prefix grammar is byte-faithful and load-bearing for the
/// harness:
///   - `IfaceParseError`     → `"Command parsing error: "`
///   - `IfaceExecutionError` → `"Execution error: "`
///   - `IfaceError` (base)   → `"ERROR: "`
///   - `ParseError`          → `"Parse ERROR: "`
///   - `RecovError`          → `"Function ERROR: "`
///   - `LowlevelError`       → `"Low-level ERROR: "` (+ `abortFunction`)
///   - `DecoderError`        → `"Decoding ERROR: "`  (+ `abortFunction`)
///
/// In the kuna port a command's `execute` returns an [`IfaceError`] (the
/// interface hierarchy); engine errors (`KunaError`/`LowlevelError` family) are
/// converted to an [`IfaceError`] at the (unported) engine call boundary, so the
/// three [`IfaceError`] kinds are the arms reachable today.  The remaining arms
/// are transcribed in [`render_engine_error`] for when the engine integration
/// lands and real `KunaError`s flow out of the command bodies; the catch
/// placement (which frame catches which) is preserved (ADR 0004).
///
/// The command runs under the loaded program's load-time options.
///
/// Returns after writing the diagnostic and calling [`IfaceStatus::evaluate_error`].
pub fn execute(status: &mut IfaceStatus) {
    let _load = status
        .get_data(DECOMPILE_MODULE)
        .and_then(|data| data.as_any().downcast_ref::<IfaceDecompData>())
        .and_then(|dcp| dcp.conf.as_ref())
        .map(|prog| prog.arch().load_scope());
    match status.run_command() {
        Ok(_) => return,
        Err(err) => {
            // The IfaceError hierarchy: ifaceParse / ifaceExecution / base.
            if err.is_parse() {
                status.out(&format!("Command parsing error: {err}\n"));
            } else if err.is_execution() {
                status.out(&format!("Execution error: {err}\n"));
            } else {
                status.out(&format!("ERROR: {err}\n"));
            }
        }
    }
    status.evaluate_error();
}

/// Render an engine-layer error (`KunaError`, the `LowlevelError` hierarchy)
/// under the exact console prefix C++ `execute` assigns its class, and run the
/// `abortFunction` side effect for the two arms that have it.
///
/// Not yet reachable from [`execute`] (no command body lets a `KunaError`
/// escape, because the engine calls are routed through `engine_unavailable` as
/// an `IfaceExecutionError`); transcribed now so the catch grammar is complete
/// and ready to wire when the engine integration lands.  Mirrors the
/// `ParseError`/`RecovError`/`LowlevelError`/`DecoderError` catch arms of C++
/// `execute`.
pub fn render_engine_error(
    err: &kuna_base::error::KunaError,
    dcp: &mut IfaceDecompData,
    out: &mut String,
) {
    use kuna_base::error::KunaError;
    match err {
        KunaError::Parse { explain } => {
            out.push_str("Parse ERROR: ");
            out.push_str(explain);
            out.push('\n');
        }
        KunaError::Recov { explain } => {
            out.push_str("Function ERROR: ");
            out.push_str(explain);
            out.push('\n');
        }
        KunaError::Decoder { explain } => {
            out.push_str("Decoding ERROR: ");
            out.push_str(explain);
            out.push('\n');
            dcp.abort_function(out);
        }
        // The remaining KunaError variants are all part of the C++
        // `LowlevelError` hierarchy (RecovError aside, handled above), which the
        // `catch(LowlevelError &)` frame catches.
        other => {
            out.push_str("Low-level ERROR: ");
            out.push_str(other.explain());
            out.push('\n');
            dcp.abort_function(out);
        }
    }
}

/// C++ free function `mainloop(IfaceStatus *status)` (`ifacedecomp.cc`): execute
/// commands as they become available.
///
/// Drives the nested loop: drain the current input stream
/// (writing the prompt and running each command via [`execute`]), then break on
/// `done`, break if there is no script to pop, else `popScript` and continue.
/// The C++ `optr->flush()` is a no-op in the buffer-backed [`IfaceStatus`] (the
/// binary drains `optr`), so it is elided.
pub fn mainloop(status: &mut IfaceStatus) {
    loop {
        while !status.is_stream_finished() {
            status.write_prompt();
            // C++ optr->flush() — no-op against the in-memory buffer.
            execute(status);
        }
        if status.done {
            break;
        }
        if status.num_input_stream_size() == 0 {
            break;
        }
        status.pop_script();
    }
}

#[cfg(test)]
mod tests;
