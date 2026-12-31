//! Shared **decompile-project core**: the whole-binary decompile loop
//! ([`decompile_targets`] / [`decompile_pulled`] / [`FuncResult`] /
//! [`render_c`]) and the four project-export artifact builders behind
//! `kuna decompile-project` (`<name>.c` / `<name>.h` / `<name>.asm` /
//! `README.md`).
//!
//! A `--stream` export builds the same artifacts incrementally: it pulls targets
//! one at a time ([`decompile_pulled`]), steers the order with
//! [`FuncResult::callee_hints`], renders its README from a snapshot
//! ([`ReadmeFacts`] / [`render_readme`] / [`render_readme_streaming`]) rather
//! than from the program, and drives the disassembly in bounded steps
//! ([`crate::project_stream`]).
//!
//! Used by both the `kuna` CLI (`kuna-cli`'s `decompile-all` /
//! `decompile-project` surfaces) and the `kuna_wasm` in-browser front-end —
//! moved here from `kuna-cli` so a `wasm32-wasip1` build can reach it without
//! `kuna-cli`'s subprocess machinery.  The callers keep their own argument
//! parsing / program loading (`load_program` / `resolve_targets` stay in
//! `kuna-cli`); everything here operates on an already-loaded
//! [`ConsoleProgram`] and the resolved [`FunctionEntry`] target list.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use kuna_analysis::loader::elf_plt::aarch64_plt_forwards;
use kuna_base::address::Address;
use kuna_decomp::decompile_drive::{
    extract_type_definitions, extract_variables, print_c, print_c_prototype,
    print_c_with_provenance, print_c_with_srcmap, GlobalInfo, LineMapping, TypeInfo, VarInfo,
};
use kuna_decomp::funcdata::Funcdata;
use kuna_decomp::kuna_dataspace::{self, DataSpace};
use kuna_num::opcodes::OpCode;
// `ConsoleProgram::sections` documents its `flags` word as exactly the
// `kuna_sleigh::loadimage::section_flags` constant set (UNALLOC=1, NOLOAD=2,
// CODE=4, DATA=8, READONLY=16).  kuna-console depends on kuna-sleigh, so the
// real constants are used directly here (kuna-cli, which deliberately does not
// depend on kuna-sleigh, used to mirror the stable, upstream-fixed CODE bit).
use kuna_sleigh::loadimage::section_flags;

use crate::engine::{ConsoleProgram, EntryProvenance, FunctionEntry, ObjectLocation};
pub use crate::kuna_stringoverlaps::GlobalAliasNames;

/// `dat_` blocks larger than this are truncated in the `.asm` data tail (the
/// printer's `dat_<hex>` names carry no size; the label only marks the start).
const DAT_SIZE_CAP: u64 = 32;

pub const DEFAULT_FN_BUDGET_SECONDS: u64 = 120;
pub const FAST_WHOLE_BINARY_FN_BUDGET_SECONDS: u64 = 10;

pub fn default_fn_budget_seconds(mode: &str, whole_binary: bool) -> u64 {
    if mode == "fast" && whole_binary {
        FAST_WHOLE_BINARY_FN_BUDGET_SECONDS
    } else {
        DEFAULT_FN_BUDGET_SECONDS
    }
}

/// One decompiled function's result (success carries `code`; failure carries
/// `error`).
#[derive(Clone)]
pub struct FuncResult {
    pub android_calls: Option<Box<kuna_decomp::kuna_androidcalls::AndroidCalls>>,
    pub stack_objects: Vec<kuna_decomp::kuna_stackobjectinfo::StackObjectInfo>,
    pub name: String,
    /// User-facing address, in the target's address units for a raw image.
    pub address: u64,
    /// Engine address, always stored as a byte offset.
    pub byte_address: u64,
    /// The entry's byte extent, carried through from
    /// [`FunctionEntry::size`](crate::engine::FunctionEntry::size) so this
    /// surface and the `functions` inventory report ONE number with one meaning.
    ///
    /// An inventory fact, not a decompile result: it is reported even when the
    /// function errored, and it does NOT come from the recovered
    /// `Funcdata::get_size()`, which is the caller's requested flow bound and so
    /// is `0` on every whole-binary run (the bound is always "unbounded").
    pub size: i64,
    pub code: Option<String>,
    pub error: Option<String>,
    /// The `.h` prototype line (`<ret> <name>(<params>);`), captured only when
    /// the caller asked for it (`want_proto`): the `decompile-project` export's
    /// header, and `decompile-graph`'s per-function row.  Always `None` on the
    /// `decompile-all` path, which does not serialize prototypes.
    pub proto: Option<String>,
    /// Actual C identifier used by project definitions and prototypes. Selection
    /// names and aliases retain their inventory meaning, including in streams.
    pub emitted_c_name: Option<String>,
    /// Complete declarations for named callees, retained when bodies stream out.
    pub call_declarations: Vec<String>,
    /// The registers the C names as variables (`mpidr_el1`), which the project
    /// header declares. Empty unless the caller asked for prototypes.
    pub registers: Vec<kuna_decomp::kuna_unitregisters::RegisterDecl>,
    /// Private project/worker contracts for live callwide proofs.
    pub callwide_prototypes: Vec<kuna_decomp::kuna_callwide::ExportPrototype>,
    pub variables: Vec<VarInfo>,
    /// (kuna `structdefs`) The composite/enum/typedef definitions this
    /// function's C names, in definition-before-use order. Empty unless the
    /// option is on — the same decision that prints them above the body.
    pub types: Vec<TypeInfo>,
    /// (kuna `globalref`) The globals the C names by address (`&dat_2b080`),
    /// with the declaration the project header gives each. Never serialized
    /// into `decompile-all --json`; the `decompile-project` header declares them.
    pub globals: Vec<GlobalInfo>,
    /// (kuna `structheadless`) The records a call argument is cast from or to,
    /// whose definitions the project header marks as aliased.
    pub viewed_records: Vec<String>,
    pub line_mappings: Vec<LineMapping>,
    /// (kuna, issue #197) Every OTHER name this entry carries — a generic
    /// `sub_<addr>` placeholder, an ELF weak/strong twin, a PE
    /// decorated/undecorated pair.  Carried through from
    /// [`crate::engine::FunctionEntry`] so collapsing the enumeration to one
    /// record per entry loses no name; empty for a target the caller named
    /// itself (`--addr` on an address the enumeration does not know).
    pub aliases: Vec<String>,
    /// Original object-file coordinate for a relocatable definition.
    pub object_location: Option<ObjectLocation>,
    /// (kuna `--stream`) Byte addresses this function reaches: the entry address
    /// of every direct `CALL`, plus every constant that names a known function
    /// entry living in code (the address-taken case — `_start` hands `main` to
    /// `__libc_start_main` as a pointer).  Thumb-bit normalized, sorted,
    /// deduped, and never containing this function's own entry.
    ///
    /// A SCHEDULING HINT for `kuna decompile-project --stream`, which decompiles
    /// a function's callees before unrelated functions so the export fills in
    /// entry-point-first.  It is NOT the CLI's call-edge model (`CallGraph` in
    /// kuna-cli, which answers reference questions from the xref index over the
    /// whole image) and is never serialized into any exported document.  Empty on
    /// every error record, and on every run that did not ask for it
    /// ([`DecompileOptions::want_callee_hints`]).
    pub callee_hints: Vec<u64>,
    /// (kuna `coverage`) The bytes of every instruction the decompile decoded
    /// for this function, in the units of `address`
    /// ([`crate::kuna_coverage::output_ranges`]): the body [`size`](Self::size)
    /// only bounds. Kept when the C fails to render; empty when the decompile
    /// itself failed or never ran.
    pub ranges: Vec<(u64, u64)>,
    /// (kuna `flowgraph`) The instruction-level control-flow graph of the flow
    /// the decompile followed, addresses in the units of `address`
    /// ([`crate::kuna_coverage::output_flow`]). `None` unless the thread asked
    /// for it with [`kuna_decomp::kuna_flowgraph::keep`]. Kept when the C fails to
    /// render, and when the decompile fails after its flow; `None` when it
    /// failed before that or never ran, and for a flow that cannot be read as
    /// instructions
    /// ([`kuna_decomp::kuna_flowgraph`]).
    pub flow: Option<std::sync::Arc<kuna_decomp::kuna_flowgraph::FlowGraph>>,
    /// (kuna `structsynth`) What this decompile asked the synthesized-structure
    /// ledger, recorded only by a `--jobs` worker whose architecture carries the
    /// shard hook, so the parent can name every `struct_N` as the serial run
    /// does. `None` everywhere else.
    pub synth: Option<kuna_decomp::kuna_structsynth::shard::FunctionRecord>,
    /// Internal facts from this render, reconciled only by buffered drivers.
    pub pointerargs: Option<kuna_decomp::kuna_pointerargs::Record>,
    /// (kuna `varargsave`) The body prints a folded `va_start`, whose
    /// `va_list` the project header declares by including `<stdarg.h>`; set by
    /// the printer where it emits that initializer, never read from the text.
    pub stdarg: bool,
    /// (kuna) Whether the function's prototype was input-locked when it
    /// rendered: its parameters were stated (a declaration, the binary's type
    /// information, a prototype parked for its name) rather than recovered.
    /// `None` on every record that did not render.
    pub input_locked: Option<bool>,
    /// The analysis warnings `code` carries as comments, each at the address
    /// the engine recorded it at (in the target's address units). Empty on
    /// every error record.
    pub warnings: Vec<kuna_decomp::kuna_functionwarnings::Warning>,
    /// The token source map, captured only when the caller asked for it
    /// ([`DecompileOptions::want_tokens`]).
    pub detail: Option<Box<crate::inspect::FuncDetail>>,
}

impl FuncResult {
    /// (kuna outlang) How many jumps this body takes that the Rust back-end had
    /// no form for, each rendered as a diverging `panic!` whose path is not a
    /// translation of the binary.
    ///
    /// Derived from the rendered text rather than carried as a counter, because
    /// the text is the one thing every surface holds: the forked `decomp_dbg`
    /// transcript, the in-process record, a `--jobs` worker's framed result and
    /// the WASM document all round-trip `code` and none of them round-trip
    /// engine state. Zero for C output, which spells the jump as a real `goto`.
    pub fn unstructured_gotos(&self) -> usize {
        self.code.as_deref().map_or(0, kuna_decomp::kuna_langrust::count_unstructured_gotos)
    }

    /// The decompile ran into bytes that do not decode: one of its `warnings`
    /// has kind `bad-instruction`. The body still counts as decompiled.
    pub fn hit_bad_instruction(&self) -> bool {
        self.warnings.iter().any(|warning| warning.kind() == "bad-instruction")
    }
}

/// Reconcile calls only after the buffered driver's accepted results are final.
/// Workers carry facts without applying them to an incomplete shard. Calls are
/// consumed, so a second reconciliation changes nothing. A recorded site that
/// no longer matches the text leaves only that argument uncast; every
/// successful result still supplies the declarations it printed.
pub fn reconcile_pointer_arguments(results: &mut [FuncResult]) {
    use kuna_decomp::kuna_pointerargs;
    if !results.iter().any(|r| r.pointerargs.as_ref().is_some_and(|r| !r.calls.is_empty())) {
        return;
    }
    let definitions = kuna_pointerargs::definitions(
        results
            .iter()
            .filter(|r| r.error.is_none() && r.code.is_some())
            .filter_map(|r| r.pointerargs.as_ref()),
    );
    for result in results.iter_mut() {
        let Some(record) = &mut result.pointerargs else { continue };
        let edits = kuna_pointerargs::insertions(record, &definitions);
        record.calls.clear();
        let Some(original) = result.code.as_deref().filter(|_| result.error.is_none()) else {
            continue;
        };
        if edits.is_empty() {
            continue;
        }
        let applied = kuna_pointerargs::apply(original, &edits);
        if let Some(detail) = result.detail.as_mut() {
            detail.follow_casts(original, &applied.inserted, &applied.code);
        }
        result.code = Some(applied.code);
    }
}

/// The reconciliation of a buffered batch's final results: a field every call
/// goes through at one type loses its casts ([`crate::kuna_calledfields`]), which
/// moves the calls' recorded sites, then the calls. This batch prints no header,
/// so each function keeps its own spelling of its globals.
pub fn reconcile_document(results: &mut [FuncResult]) {
    crate::kuna_calledfields::reconcile(results);
    reconcile_pointer_arguments(results);
}

/// [`reconcile_document`] for a batch whose header declares the globals, a
/// project export's: a named global the functions read at two types is
/// reconciled too ([`crate::kuna_globaltypes`]), after the fields and before the
/// calls, whose sites move with it.
pub fn reconcile_export(results: &mut [FuncResult]) {
    crate::kuna_calledfields::reconcile(results);
    crate::kuna_globaltypes::reconcile(results);
    reconcile_pointer_arguments(results);
}

/// The run-level verdict of a non-empty decompile batch.
///
/// Per-function failures stay isolated records while at least one body was
/// produced. A selected batch that produced no body at all is different: there
/// is no decompilation for the caller to consume, so every CLI whole-binary
/// surface reports one run-level error after preserving its records/artifacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchOutcome {
    selected: usize,
    bodies: usize,
}

impl BatchOutcome {
    pub fn of(results: &[FuncResult]) -> Self {
        Self::new(results.len(), results.iter().filter(|r| r.code.is_some()).count())
    }

    pub fn new(selected: usize, bodies: usize) -> Self {
        debug_assert!(bodies <= selected);
        Self { selected, bodies }
    }

    pub fn all_failed_error(self, binary: &str) -> Option<String> {
        (self.selected > 0 && self.bodies == 0).then(|| {
            let function = if self.selected == 1 { "function" } else { "functions" };
            let record = if self.selected == 1 { "record" } else { "records" };
            format!(
                "decompilation produced zero function bodies for {} selected {function} in \
                 {binary}; see the per-function error {record}",
                self.selected
            )
        })
    }
}

/// What a decompile batch captures beyond the C itself.
///
/// `single_target` is an explicit input rather than a count: it gates the
/// `--assert` plane's unqualified directives (a directive that names no function
/// binds to "the function under decompile", which is only unambiguous when the
/// run selected exactly one), and a pull-based batch does not know its own
/// length up front.
#[derive(Debug, Clone, Copy, Default)]
pub struct DecompileOptions {
    pub no_vars: bool,
    pub want_proto: bool,
    pub want_provenance: bool,
    /// Collect [`FuncResult::callee_hints`] — the `--stream` scheduler's frontier.
    pub want_callee_hints: bool,
    /// (kuna `structdefs`) This caller renders a header that already defines
    /// every type the bodies name, so the bodies must not repeat them: the
    /// `decompile-project` export (and the WASM form of it), whose `.h` block
    /// comes from the same factory through the same `render_type_definitions`.
    /// Only a surface that emits such a header sets it — a document of bare
    /// per-function C (`decompile-all`, `decompile-graph`) has nowhere else to
    /// carry a definition, so it keeps the preamble.
    pub header_carries_types: bool,
    /// (kuna `protoorder`) State this target's recovered prototype for the
    /// callers decompiled after it; the driver clears it inside a call-graph
    /// cycle.
    pub park_recovered_proto: bool,
    pub single_target: bool,
    /// Capture the token source map ([`FuncResult::detail`]); implies the
    /// provenance render.
    pub want_tokens: bool,
    /// Record [`FuncResult::pointerargs`] for a buffered driver. A batch that
    /// returns its results ([`decompile_targets_with`]) reconciles them itself;
    /// a pulled caller owns that step.
    pub want_pointer_arguments: bool,
}

/// Record what the decompile `fd` of the function at `entry` found that the
/// decompiles of other functions read.
fn record_for_others(
    prog: &mut ConsoleProgram,
    entry: &Address,
    name: &str,
    byte_address: u64,
    fd: &mut Funcdata,
    opts: &DecompileOptions,
) {
    // (kuna `narrowargs callers`) Record what this function passes at each call.
    if prog.arch().kuna_callerargs.recording {
        kuna_decomp::kuna_callerargs::record(prog.arch_mut(), entry, fd);
    }
    // (kuna `calleereginputs custom`) Record what this function read on
    // entry and the calls it printed, for the two-sided decision.
    if kuna_decomp::kuna_calleereginputs::custom_applies(prog.arch()) {
        kuna_decomp::kuna_calleereginputs::record(prog.arch_mut(), entry, fd);
    }
    // (kuna `protoorder`) State what this function's recovery found for its callers.
    if opts.park_recovered_proto {
        let mode = prog.arch().protoorder;
        let outcome = kuna_decomp::kuna_protoorder::park_recovered(
            prog.arch_mut(),
            entry,
            name,
            fd,
            fd.get_func_proto(),
            mode,
        );
        if protoorder_trace() {
            match &outcome {
                Ok(r) => eprintln!(
                    "[protoorder] state {name} @0x{byte_address:x} params={} trimmed={}",
                    r.pieces.intypes.len(),
                    r.trimmed
                ),
                Err(reason) => eprintln!(
                    "[protoorder] decline {name} @0x{byte_address:x} {}",
                    reason.as_str()
                ),
            }
        }
    }
    // (kuna `callrettype`) State what this function returns for its callers.
    if opts.park_recovered_proto {
        kuna_decomp::kuna_callrettype::record(prog.arch_mut(), entry, fd);
        // (kuna `narrowret`) And the narrow value it returns zero-extended.
        kuna_decomp::kuna_narrowret::record(prog.arch_mut(), entry, fd);
        // (kuna `voidret`) And whether it returns nothing a caller reads.
        kuna_decomp::kuna_voidret::record(prog.arch_mut(), entry, fd);
        // (kuna) And where the results it reads and its parameters go.
        kuna_decomp::kuna_liveresults::record(prog.arch_mut(), entry, fd);
        // (kuna) And the guard bytes its callers set.
        kuna_decomp::kuna_callguards::record(prog.arch_mut(), entry, fd);
        // (kuna `cycleargs`) And the slots it passes its callees.
        kuna_decomp::kuna_cycleargs::record(prog.arch_mut(), entry, fd);
        // (kuna) And whether it never returns, with the slots it passes.
        kuna_decomp::kuna_terminalargs::record(prog.arch_mut(), entry, fd);
        // (kuna `elemptr`) And which of its pointers are indexed buffers.
        kuna_decomp::kuna_elemptr::state(prog.arch_mut(), entry, fd);
        // (kuna `gottailcall`) And whether a tail call to it loses nothing.
        kuna_decomp::kuna_gottailcall::record(prog.arch_mut(), entry, fd);
    }
    // (kuna `calleevote`) Record what this function passes at each call.
    if prog.arch().kuna_calleevote.recording {
        kuna_decomp::kuna_calleevote::record(prog.arch_mut(), entry, fd);
    }
    // (kuna `structmerge flow`) And which pointers it passes on unchanged.
    if prog.arch().kuna_structflow.recording {
        kuna_decomp::kuna_structflow::record(prog.arch_mut(), entry, fd);
    }
    if prog.arch().kuna_structflow.watching {
        kuna_decomp::kuna_structflow::note_uses(prog.arch_mut(), entry, fd);
    }
    // (kuna `callbacktype`) Record every constant it hands to a
    // declared callback slot.
    if prog.arch().kuna_callbacktype.recording {
        kuna_decomp::kuna_callbacktype::record(prog.arch_mut(), entry, fd);
    }
    // (kuna `elemptr`) Record what this function said about each global.
    kuna_decomp::kuna_elemptr::record(prog.arch_mut(), fd);
}

/// Decompile each `(name, entry)` target in turn against the already-loaded
/// program, returning one [`FuncResult`] per target (success or per-function
/// `error` — a bad function never aborts the batch).  `want_proto`
/// additionally captures the function's prototype line
/// ([`print_c_prototype`]) inside the same panic guard as the C render — for
/// the `decompile-project` `.h` and for `decompile-graph`'s rows.
/// `want_provenance` runs the markup emitter after the plain render and
/// resolves its token references against the IR.
///
/// The eager form of [`decompile_pulled`], with `single_target` derived from the
/// target count.
pub fn decompile_targets(
    prog: &mut ConsoleProgram,
    targets: Vec<FunctionEntry>,
    no_vars: bool,
    want_proto: bool,
    want_provenance: bool,
) -> Vec<FuncResult> {
    let opts = DecompileOptions {
        no_vars,
        want_proto,
        want_provenance,
        want_callee_hints: false,
        header_carries_types: false,
        park_recovered_proto: false,
        single_target: targets.len() == 1,
        want_tokens: false,
        want_pointer_arguments: false,
    };
    decompile_batch(prog, targets, &opts, &mut |_| {})
}

/// [`decompile_targets`] with every option explicit: the same batch, including
/// the synthesized-structure convergence sweep, so one target decompiled here
/// prints exactly what it prints in a whole-program batch of one.
pub fn decompile_targets_with(
    prog: &mut ConsoleProgram,
    targets: Vec<FunctionEntry>,
    opts: &DecompileOptions,
) -> Vec<FuncResult> {
    decompile_batch(prog, targets, opts, &mut |_| {})
}

/// The project-export form of [`decompile_targets`]: prototypes for the `.h`,
/// and no type-definition preamble in the bodies
/// ([`DecompileOptions::header_carries_types`]) because that same `.h` defines
/// every type they name.
///
/// Its own function so the decision lives with the surface that renders the
/// header, not with a flag that happens to travel with it.
pub fn decompile_export_targets(
    prog: &mut ConsoleProgram,
    targets: Vec<FunctionEntry>,
) -> Vec<FuncResult> {
    let opts = export_options(targets.len() == 1);
    decompile_batch(prog, targets, &opts, &mut |_| {})
}

/// The options [`decompile_export_targets`] runs with, for a driver that owns
/// the loop itself (the callee-first order) and still wants the export's answer.
pub fn export_options(single_target: bool) -> DecompileOptions {
    DecompileOptions {
        no_vars: false,
        want_proto: true,
        want_provenance: false,
        want_callee_hints: false,
        header_carries_types: true,
        park_recovered_proto: false,
        single_target,
        want_tokens: false,
        want_pointer_arguments: true,
    }
}

fn decompile_batch(
    prog: &mut ConsoleProgram,
    targets: Vec<FunctionEntry>,
    opts: &DecompileOptions,
    landed: &mut dyn FnMut(&FuncResult),
) -> Vec<FuncResult> {
    let mut out = decompile_unreconciled(prog, targets, opts, landed);
    reconcile_batch(opts, &mut out);
    out
}

/// The reconciliation `opts` asks for, once over a batch's final results.
pub fn reconcile_batch(opts: &DecompileOptions, results: &mut [FuncResult]) {
    if opts.want_pointer_arguments && opts.header_carries_types {
        reconcile_export(results);
    } else if opts.want_pointer_arguments {
        reconcile_document(results);
    }
}

/// A batch whose results are not final: [`reconcile_batch`] is the caller's to
/// run once they are. `opts.single_target` says whether the batch is all the run
/// decompiles, and not how many of its functions this pass does again.
pub fn decompile_unreconciled(
    prog: &mut ConsoleProgram,
    targets: Vec<FunctionEntry>,
    opts: &DecompileOptions,
    landed: &mut dyn FnMut(&FuncResult),
) -> Vec<FuncResult> {
    crate::assertions::seed_loop_callees(prog, &targets);
    let mut out = Vec::with_capacity(targets.len());
    // Only the surfaces that can decide a function again pay for the replay list.
    let replay = if prog.arch().struct_synth.fires() || prog.arch().elem_ptr {
        targets.clone()
    } else {
        Vec::new()
    };
    kuna_decomp::kuna_elemptr::start(prog.arch_mut(), opts.single_target && targets.len() <= 1);
    let mut pending = targets.into_iter();
    decompile_pulled(prog, opts, &mut || pending.next(), &mut |r| {
        landed(&r);
        out.push(r);
    });
    converge_synthesized_structs(prog, opts, &replay, &mut out, &mut |_| {});
    converge_element_globals(prog, opts, &replay, &mut out);
    kuna_decomp::kuna_elemptr::stop(prog.arch_mut());
    out
}

/// (kuna `elemptr`) Decide again the functions that typed a global some other
/// function of the batch disagrees about, with that global blocked for them: a
/// global is an array of `T` only where every function that says something
/// about it agrees. Two rounds at most: a redo that blocks a global can only
/// withdraw a type, so a second round is needed only where one function typed
/// two globals and the first redo moved the other. A redo that fails keeps the
/// first body.
pub fn converge_element_globals(
    prog: &mut ConsoleProgram,
    opts: &DecompileOptions,
    targets: &[FunctionEntry],
    out: &mut [FuncResult],
) {
    for _ in 0..2 {
        let redo = kuna_decomp::kuna_elemptr::disagreements(prog.arch_mut());
        if redo.is_empty() {
            return;
        }
        for (i, t) in targets.iter().enumerate() {
            if i >= out.len() || !redo.contains(&t.addr.get_offset()) {
                continue;
            }
            let again = decompile_entry(prog, t.clone(), opts);
            if redo_replaces(&out[i], &again) {
                out[i] = again;
            }
        }
    }
}

/// (kuna `structsynth`) Decide again the functions that named a synthesized
/// structure a later, larger one has taken over.
///
/// `structsynth` mints a `struct_N` from one function's evidence, and a function
/// decompiled later can measure MORE of the same record. The earlier name cannot
/// be widened -- the type factory refuses a second definition of a held name --
/// so the larger layout is minted beside it and the earlier one is superseded.
/// A whole-program batch would then print two names for one record, the smaller
/// one only because it was decided first.
///
/// This runs once, after the batch, over exactly the results that name a
/// superseded structure, and the ledger lookup now answers each with the
/// survivor where the survivor is in its reach. It is one sweep, not a fixed
/// point. The growth bounds are not transitive, so a survivor can be out of
/// reach, and that function keeps the superseded structure it was given, which
/// still answers for it: its record ends with two names. The sweep mints no new
/// name as long as a function measures the same layout as it did the first
/// time, because the structure it was given first still answers for it.
///
/// A redo that fails where the first pass succeeded -- a watchdog budget spent
/// the second time round -- keeps the first body. `starting` is told the index
/// of each redo before it runs.
///
/// A batch that synthesized nothing pays one ledger probe for the whole run.
pub fn converge_synthesized_structs(
    prog: &mut ConsoleProgram,
    opts: &DecompileOptions,
    targets: &[FunctionEntry],
    out: &mut [FuncResult],
    starting: &mut dyn FnMut(usize),
) {
    let stale = superseded_struct_names(prog);
    converge_structs(prog, opts, targets, out, starting, stale);
}

/// [`converge_synthesized_structs`] after some of `out` were decompiled again,
/// for the structures superseded since `settled` was read.
pub fn converge_newer_structs(
    prog: &mut ConsoleProgram,
    opts: &DecompileOptions,
    targets: &[FunctionEntry],
    out: &mut [FuncResult],
    settled: &[String],
) {
    let mut stale = superseded_struct_names(prog);
    stale.retain(|name| !settled.contains(name));
    converge_structs(prog, opts, targets, out, &mut |_| {}, stale);
}

fn converge_structs(
    prog: &mut ConsoleProgram,
    opts: &DecompileOptions,
    targets: &[FunctionEntry],
    out: &mut [FuncResult],
    starting: &mut dyn FnMut(usize),
    stale: Vec<String>,
) {
    if stale.is_empty() {
        return;
    }
    let stale = TypeNames::new(&stale);
    let redo: Vec<usize> = out
        .iter()
        .enumerate()
        .filter(|(i, r)| *i < targets.len() && stale.named_by(r))
        .map(|(i, _)| i)
        .collect();
    for i in redo {
        starting(i);
        let again = decompile_entry(prog, targets[i].clone(), opts);
        if redo_replaces(&out[i], &again) {
            out[i] = again;
        }
    }
}

/// (kuna `structsynth`) The synthesized structures a later, larger one has
/// superseded so far in this run: what the convergence sweep looks for. Empty
/// when `structsynth` is off.
pub fn superseded_struct_names(prog: &ConsoleProgram) -> Vec<String> {
    if !prog.arch().struct_synth.fires() {
        return Vec::new();
    }
    kuna_decomp::kuna_structsynth::ledger::superseded_names(prog.arch().types())
}

/// Does the sweep's second decompile replace the first one?
pub fn redo_replaces(first: &FuncResult, again: &FuncResult) -> bool {
    again.error.is_none() || first.error.is_some()
}

/// Does this result spell any of `names` as a type name?
///
/// The C text, the `.h` prototype line and the exported variable rows are every
/// surface a type name reaches. The match is on whole identifiers, so `struct_1`
/// does not answer for `struct_10`.
pub fn names_any_type(r: &FuncResult, names: &[String]) -> bool {
    type_surfaces(r).any(|hay| names.iter().any(|n| contains_identifier(hay, n)))
}

/// Type names to look for in many results: [`names_any_type`] with the names
/// hashed once, so a result's text is split into identifiers once rather than
/// searched once per name.
pub struct TypeNames {
    words: std::collections::HashSet<String>,
    /// Names that are not one run of identifier characters, searched as
    /// [`names_any_type`] searches them.
    others: Vec<String>,
}

impl TypeNames {
    pub fn new(names: &[String]) -> Self {
        let word = |n: &String| !n.is_empty() && n.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_');
        TypeNames {
            words: names.iter().filter(|n| word(n)).cloned().collect(),
            others: names.iter().filter(|n| !word(n)).cloned().collect(),
        }
    }

    /// Does `r` spell any of the names as a type name?
    pub fn named_by(&self, r: &FuncResult) -> bool {
        type_surfaces(r).any(|hay| {
            identifiers(hay).any(|w| self.words.contains(w)) || self.others.iter().any(|n| contains_identifier(hay, n))
        })
    }
}

/// Every text of `r` a type name can reach, in the order [`names_any_type`] reads them.
fn type_surfaces(r: &FuncResult) -> impl Iterator<Item = &str> {
    r.code.as_deref().into_iter()
        .chain(r.proto.as_deref())
        .chain(r.call_declarations.iter().map(String::as_str))
        .chain(r.variables.iter().map(|v| v.type_name.as_str()))
        .chain(r.types.iter().map(|t| t.name.as_str()))
        .chain(r.globals.iter().map(|g| g.declaration.as_str()))
}

/// Is `needle` in `hay` as a whole C identifier?
fn contains_identifier(hay: &str, needle: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut from = 0;
    while let Some(rel) = hay[from..].find(needle) {
        let at = from + rel;
        let end = at + needle.len();
        let before_ok = hay[..at].chars().next_back().is_none_or(|c| !word(c));
        let after_ok = hay[end..].chars().next().is_none_or(|c| !word(c));
        if before_ok && after_ok {
            return true;
        }
        from = at + 1;
    }
    false
}

/// One target's decompile, for a caller holding a single [`FunctionEntry`].
pub fn decompile_entry(
    prog: &mut ConsoleProgram,
    target: FunctionEntry,
    opts: &DecompileOptions,
) -> FuncResult {
    let mut pending = Some(target);
    let mut out = None;
    decompile_pulled(prog, opts, &mut || pending.take(), &mut |r| out = Some(r));
    out.expect("decompile_pulled emits exactly one result per target")
}

/// A hidden callee drive cannot replay another function's local directives.
/// Program-scoped prototypes and byte/data assertions are already installed.
fn raw_return_override_owners(prog: &ConsoleProgram) -> Vec<u64> {
    use crate::assertions::Body;
    use crate::engine::{EntryLookupError, EntrySelector};

    let mut owners = Vec::new();
    if !prog.arch().kuna_raw_thumb_call_returns.is_empty() {
        for directive in prog.assertions() {
            let name = match &directive.body {
                Body::Flow { func: Some(name), .. }
                | Body::Callee { func: Some(name), .. }
                | Body::CallProto { func: Some(name), .. }
                | Body::Type { func: Some(name), .. } => name,
                _ => continue,
            };
            match prog.resolve_entry(&EntrySelector::Name(name.clone())) {
                Ok(entry) => owners.push(entry.addr.get_offset()),
                Err(EntryLookupError::Ambiguous { candidates, .. }) => {
                    owners.extend(candidates.into_iter().map(|entry| entry.addr.get_offset()));
                }
                Err(_) => {}
            }
        }
    }
    owners.sort_unstable();
    owners.dedup();
    owners
}

/// The pull/push form of [`decompile_targets`]: take targets from `next` until
/// it returns `None`, handing each finished [`FuncResult`] to `sink` before the
/// next target is decompiled.
///
/// Exactly one result per target, in the order `next` produced them — the
/// streaming project export consumes results as they land instead of waiting for
/// the whole batch, and feeds `next` from a scheduler that the results
/// themselves steer ([`FuncResult::callee_hints`]).
///
/// The callee-hint context (the program's function-entry set and its code
/// ranges) is built once per call, on the first target, and only when
/// `opts.want_callee_hints` is set.
pub fn decompile_pulled(
    prog: &mut ConsoleProgram,
    opts: &DecompileOptions,
    next: &mut dyn FnMut() -> Option<FunctionEntry>,
    sink: &mut dyn FnMut(FuncResult),
) {
    crate::kuna_callwide::prepare(prog);
    // (kuna `varargsave`) An export's header includes <stdarg.h> for a folded
    // function, so a function of the export named like one of its macros makes
    // every fold refuse; the inventory is the export's superset.
    let clash = (prog.arch().vararg_save && prog.arch().archid.starts_with("AARCH64:"))
        .then(|| prog.stdarg_clash().map(str::to_owned))
        .flatten();
    prog.arch_mut().kuna_stdarg_clash = clash;
    let android = prog.arch().android_calls.clone();
    let mut sink = |mut result: FuncResult| {
        let entry = result.byte_address;
        let java = android.java_in(entry);
        let binder: Vec<_> = android.binder.iter().filter(|service| {
            [service.create, service.destroy, service.transact].contains(&entry)
                || result.ranges.iter().any(|&(lo, hi)| (lo..hi).contains(&service.define_site))
        }).cloned().collect();
        if !java.is_empty() || !binder.is_empty() {
            result.android_calls = Some(Box::new(kuna_decomp::kuna_androidcalls::AndroidCalls {
                java: java.to_vec(),
                binder,
                java_limited: android.java_limited,
            }));
        }
        sink(result)
    };
    let DecompileOptions {
        no_vars,
        want_proto,
        want_provenance,
        header_carries_types,
        single_target,
        want_tokens,
        want_pointer_arguments,
        ..
    } = *opts;
    prog.arch_mut().kuna_float_scan_batch = !single_target;
    // (kuna `structdefs`) A project export's bodies do NOT carry the
    // type-definition preamble: they `#include` the generated header, and
    // `build_header` renders every one of those definitions into it from the
    // same factory through the same `render_type_definitions`. Printing them
    // again above each body would redefine them. Only a caller that renders
    // such a header says so ([`DecompileOptions::header_carries_types`]);
    // every other batch keeps the preamble, because its document has nothing
    // else that carries a definition. Restored on the way out so one program
    // can drive both surfaces.
    let previous_header = prog.arch().print().options.header_carries_types;
    prog.arch_mut().print_mut().options.header_carries_types = header_carries_types;
    let preamble = prog.arch().print().options.struct_defs();
    if header_carries_types && preamble {
        prog.arch_mut().print_mut().options.set_struct_defs(false);
    }
    let mut hints: Option<CalleeHintContext> = None;
    let raw_return_override_owners = raw_return_override_owners(prog);
    while let Some(FunctionEntry {
        name,
        addr: entry,
        aliases,
        size,
        object_location,
        provenance,
        ..
    }) = next()
    {
        if opts.want_callee_hints && hints.is_none() {
            hints = Some(CalleeHintContext::new(prog));
        }
        let byte_address = entry.get_offset();
        let address = prog.output_code_offset(byte_address);
        if !prog.is_body_entry(byte_address) {
            let error = crate::engine::EntryLookupError::BodylessImport {
                selector: name.clone(),
                name: name.clone(),
                address: byte_address,
            }
            .to_string();
            sink(FuncResult {
                code: None,
                name,
                address,
                byte_address,
                size: size as i64,
                error: Some(error),
                proto: None,
                emitted_c_name: None,
                call_declarations: Vec::new(),
                registers: Vec::new(),
                callwide_prototypes: Vec::new(),
                variables: Vec::new(),
                types: Vec::new(),
                android_calls: None,
                stack_objects: Vec::new(),
                globals: Vec::new(),
                viewed_records: Vec::new(),
                line_mappings: Vec::new(),
                aliases,
                object_location,
                callee_hints: Vec::new(),
                ranges: Vec::new(),
                flow: None,
                synth: None,
                pointerargs: None,
                stdarg: false,
                input_locked: None,
                warnings: Vec::new(),
                detail: None,
            });
            continue;
        }
        // (kuna) An entry with no mapped bytes is an EXTERNAL, not a decompile
        // failure: a relocatable object's undefined symbols carry an address
        // only so a call to one renders by name, and the
        // definition lives in another module. The whole-binary surfaces never
        // reach one (`function_entries_executable` drops them), but selecting one
        // by name or address — clicking its row in the browser inventory — used to
        // run the lifter against unmapped memory and report the resulting
        // "Unable to load 512 bytes at ..." as if the function had failed to
        // decompile. Say what it actually is instead. See
        // `ConsoleProgram::entry_bytes_mapped`.
        if !prog.entry_bytes_mapped(&entry) && provenance == EntryProvenance::UndefinedExternal {
            sink(FuncResult {
                code: Some(format!(
                    "// {name}: external symbol -- no code at this address in this module\n"
                )),
                name,
                address,
                byte_address,
                size: size as i64,
                error: None,
                proto: None,
                emitted_c_name: None,
                call_declarations: Vec::new(),
                registers: Vec::new(),
                callwide_prototypes: Vec::new(),
                variables: Vec::new(),
                types: Vec::new(),
                android_calls: None,
                stack_objects: Vec::new(),
                globals: Vec::new(),
                viewed_records: Vec::new(),
                line_mappings: Vec::new(),
                aliases,
                object_location,
                callee_hints: Vec::new(),
                ranges: Vec::new(),
                flow: None,
                synth: None,
                pointerargs: None,
                stdarg: false,
                input_locked: None,
                warnings: Vec::new(),
                detail: None,
            });
            continue;
        }
        if !prog.entry_bytes_mapped(&entry) {
            sink(FuncResult {
                name,
                address,
                byte_address,
                size: size as i64,
                code: None,
                error: Some("entry address is not mapped in this input".into()),
                proto: None,
                emitted_c_name: None,
                call_declarations: Vec::new(),
                registers: Vec::new(),
                callwide_prototypes: Vec::new(),
                variables: Vec::new(),
                types: Vec::new(),
                android_calls: None,
                stack_objects: Vec::new(),
                globals: Vec::new(),
                viewed_records: Vec::new(),
                line_mappings: Vec::new(),
                aliases,
                object_location,
                callee_hints: Vec::new(),
                ranges: Vec::new(),
                flow: None,
                synth: None,
                pointerargs: None,
                stdarg: false,
                input_locked: None,
                warnings: Vec::new(),
                detail: None,
            });
            continue;
        }
        // (kuna `calleereginputs`) A selection decides for each function alone.
        kuna_decomp::kuna_calleereginputs::enter(prog.arch_mut(), byte_address);
        // Mirror IfcDecompile: re-seed this function's DWARF stack locals (so a
        // `-g` binary renders DWARF names/types) and decompile.  The drive itself
        // catches un-ported-seam panics and returns Err, so a single bad function
        // degrades to an `error` record instead of aborting the binary.
        let mapped = prog.dwarf_locals_for(byte_address);
        // (kuna, DIV-66) The SHARED per-function decompile step — the same one
        // `IfcDecompile` runs. Before it existed this loop called the drive
        // directly and so skipped Ghidra's `FormatStringAnalyzer` half-B loop (and
        // its scoped read-only propagation), which meant `--option formatstring on`
        // — named by `--mode aggressive`, and therefore by `auto` under 500 KiB —
        // was a silent no-op on every whole-binary surface. `discovered` is
        // dropped: each function is decompiled exactly once here, so there is no
        // later re-decompile to persist it for.
        // A caller-declared extent (`function bounds` / `kuna --define-function`)
        // bounds this function's flow follow; 0 — the usual case — is the natural,
        // unbounded extent.
        let declared = prog.declared_extent(byte_address);
        // (kuna `--assert`) The caller-declared facts this function is decompiled
        // AGAINST: a `prototype`/`param`/`return` directive is consumed at flow
        // time, so it has to be seeded here rather than applied afterwards. Every
        // field is empty for a run that passed no directive, which is what makes
        // the plane free (`crate::assertions`).
        let seed = crate::assertions::function_seed(prog, &name, &entry, single_target);
        // (kuna `protoorder`) `entry` is consumed by the symbol-scoped second
        // decompile below; the park needs the address afterwards.
        let park_entry = entry.clone();
        let replay = crate::assertions::has_symbol_scoped(prog, &name, single_target);
        let drive = |prog: &mut ConsoleProgram| {
            let (arch, extent) = prog.arch_and_declared_extents();
            crate::decompile_step::decompile_one_prefollowed(
                arch,
                &name,
                entry.clone(),
                declared,
                &crate::decompile_step::DecompileSeed {
                    purpose: kuna_decomp::decompile_drive::DrivePurpose::Batch,
                    mapped_symbols: &mapped,
                    usepoint_symbols: &[],
                    dynamic_symbols: &[],
                    object_assertions: &[],
                    pending_proto: seed.pending_proto.as_ref(),
                    flow_overrides: &seed.flow_overrides,
                    mapped_params: &seed.mapped_params,
                },
                &seed.proto_overrides,
                None,
                &|vma, _| raw_return_override_owners.binary_search(&vma).is_err().then(|| extent(vma)),
            )
        };
        // What other functions learn of this one is what holds without the register
        // values stated for its entry alone, so with other functions in the run it is
        // decompiled without them first.
        let unstated = (!single_target)
            .then(|| crate::kuna_entryregister::without_own(prog, &entry, |prog| drive(prog).result.ok()))
            .flatten();
        // (kuna `flowgraph`) A decompile that fails drops the flow it followed.
        let watch = kuna_decomp::kuna_flowgraph::Watch::of(entry.clone());
        let noted = replay.then(|| prog.arch().commentdb.comments_of(&entry));
        prog.arch_mut().kuna_record_names = replay;
        let step = drive(prog);
        prog.arch_mut().kuna_record_names = false;
        // (kuna `--assert`) The symbol-scoped second pass. `name`/`type` name a
        // LOCAL, and a local does not exist until a decompile has produced it --
        // so the only order in which they can work is decompile, mutate the local
        // scope, decompile again with the mutation carried across (exactly the
        // console's `decompile` / `rename` / `decompile` sequence). Emitted only
        // when such a directive actually bound to this function, so every other
        // invocation keeps its current cost.
        let mut replayed: Vec<crate::assertions::Expected> = Vec::new();
        let result = match step.result {
            Ok(fd) if replay => {
                let mut first = Some(fd);
                let mut result = Err(kuna_base::error::KunaError::lowlevel("no decompile"));
                let refused = crate::kuna_resizecheck::settle(|refused| {
                    let plain = match first.take() {
                        Some(fd) => Ok(fd),
                        None => {
                            prog.arch_mut().commentdb.replace_comments_of(&entry, noted.clone().unwrap_or_default());
                            prog.arch_mut().kuna_record_names = true;
                            let plain = drive(prog).result;
                            prog.arch_mut().kuna_record_names = false;
                            plain
                        }
                    };
                    let mut fd = match plain {
                        Ok(fd) => fd,
                        failed => {
                            result = failed;
                            return None;
                        }
                    };
                    let before = kuna_decomp::kuna_framelayout::Layout::of(prog.arch(), &fd);
                    let expected = crate::assertions::apply_symbol_scoped(prog, &mut fd, &name, single_target, refused);
                    replayed.clear();
                    let Some(expected) = expected else {
                        result = Ok(fd);
                        return None;
                    };
                    let carried = crate::assertions::carried_symbols(&fd);
                    let carried_usepoint = crate::assertions::carried_usepoint_symbols(&fd);
                    let carried_dynamic = crate::assertions::carried_dynamic_symbols(&fd);
                    let carried_objects = kuna_decomp::kuna_stackobjectasserts::specs(&fd).to_vec();
                    let carried_params = crate::kuna_paramasserts::carried(&fd, &seed.mapped_params);
                    prog.arch_mut().kuna_prior_names = kuna_decomp::kuna_stablenames::carry(&fd);
                    let second = {
                        let (arch, extent) = prog.arch_and_declared_extents();
                        crate::decompile_step::decompile_one_prefollowed(
                            arch,
                            &name,
                            entry.clone(),
                            declared,
                            &crate::decompile_step::DecompileSeed {
                                purpose: kuna_decomp::decompile_drive::DrivePurpose::Batch,
                                mapped_symbols: &carried,
                                usepoint_symbols: &carried_usepoint,
                                dynamic_symbols: &carried_dynamic,
                                object_assertions: &carried_objects,
                                pending_proto: seed.pending_proto.as_ref(),
                                flow_overrides: &seed.flow_overrides,
                                mapped_params: &carried_params,
                            },
                            &seed.proto_overrides,
                            None,
                            &|vma, _| raw_return_override_owners.binary_search(&vma).is_err().then(|| extent(vma)),
                        )
                        .result
                    };
                    prog.arch_mut().kuna_prior_names = Default::default();
                    let run = second
                        .as_ref()
                        .ok()
                        .map(|fd| crate::assertions::replayed_batch(prog, before, fd, &expected, refused));
                    replayed = expected;
                    result = second;
                    run
                });
                crate::assertions::refuse(prog, refused);
                result
            }
            other => other,
        };
        match result {
            Ok(mut fd) => {
                // (kuna `--assert`) The flow overrides the follower REFUSED are only
                // known now: `function_seed` recorded `applied` when it seeded them.
                crate::assertions::record_rejected_flow_overrides(
                    prog,
                    &name,
                    single_target,
                    &fd,
                );
                crate::assertions::record_rejected_callee_overrides(
                    prog,
                    &name,
                    single_target,
                    &fd,
                );
                if let Some((&crate::kuna_prototype_inputs::Source::Directive(slot), reason)) =
                    prog.prototype_checks.check(prog.arch(), &fd)
                {
                    let outcome = prog.assertions()[slot].rejected(reason);
                    prog.set_assertion_outcome(slot, outcome);
                }
                let call_warnings: Vec<(usize, String)> = prog
                    .prototype_checks
                    .check_calls(prog.arch(), &fd)
                    .into_iter()
                    .filter_map(|(source, warning)| match source {
                        crate::kuna_prototype_inputs::Source::Directive(slot) => Some((*slot, warning)),
                        crate::kuna_prototype_inputs::Source::Command(_) => None,
                    })
                    .collect();
                crate::kuna_entryregister::note_refuted(prog);
                for (slot, warning) in call_warnings {
                    prog.add_assertion_warning(slot, warning);
                }
                crate::assertions::record_unbound_call_prototypes(
                    prog,
                    &name,
                    single_target,
                    &fd,
                );
                // Render + extract under `catch_unwind`: the decompile drive only
                // guards the pipeline (decompile_drive.rs), so a fail-fast invariant
                // in the printer / type declarator on an exotic recovered function
                // would otherwise abort the WHOLE binary and discard every function
                // already decompiled. Containing it here honors the per-function
                // isolation contract (one bad function → one `error` record).
                match unstated {
                    None => record_for_others(prog, &park_entry, &name, byte_address, &mut fd, opts),
                    Some(Some(mut plain)) => {
                        crate::kuna_entryregister::check_signature(prog, &park_entry, &plain, &fd);
                        record_for_others(prog, &park_entry, &name, byte_address, &mut plain, opts);
                    }
                    // As for a function that does not decompile, there is nothing to record.
                    Some(None) => {}
                }
                let original_display = fd.get_display_name().to_string();
                if header_carries_types {
                    if let Some(display) = crate::kuna_projectfunctionnames::display(prog.arch(), &fd) {
                        fd.set_display_name(&display);
                    }
                } else if let Some(display) = crate::kuna_projectfunctionnames::stub_display(prog.arch(), &fd) {
                    // A PLT stub bound to its own export prints under a name of its own, as in
                    // a project, so its call to the export is not a call to itself.
                    fd.set_display_name(&display);
                }
                let emitted_name = fd.get_display_name().to_string();
                // A jump stub forwards whatever its caller passes, so a C render states
                // one whose jump kuna could not follow, and that it recovered no
                // parameters for, as taking any, the export's and `decompile-all`'s
                // alike (`unknown_stub_params`, below). A stub whose jump kuna resolved
                // keeps the prototype it proved (`stub_forwards_unknown`). A stub is
                // one by its shape (`forwards_by_shape`), or on any architecture a function
                // the image links as a stub that does nothing but that jump
                // (`is_forwarding_stub`).
                let any_args_stub = prog.arch().print().out_lang() == kuna_decomp::kuna_lang::OutLang::C
                    && !fd.get_func_proto().is_input_locked()
                    && (forwards_by_shape(prog, byte_address) || is_forwarding_stub(prog, &fd, byte_address))
                    && kuna_decomp::kuna_unitcalls::stub_forwards_unknown(prog.arch(), &fd);
                prog.arch_mut().print_mut().set_record_pointer_arguments(want_pointer_arguments);
                let line_size = prog.arch_mut().print_mut().suspend_line_size();
                let budget = kuna_decomp::decompile_drive::RenderBudget::enter(prog.arch(), &fd);
                let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if header_carries_types {
                        crate::kuna_projectfunctionnames::reserve(prog.arch(), &mut fd)
                            .expect("project C symbol names must remain distinct");
                    }
                    // Trim the surrounding newlines the same way `kuna decompile`
                    // does (`decompile.rs::trim_newlines`), so the per-function
                    // `code` is byte-identical to the single-shot path.
                    prog.arch_mut().print_mut().take_va_start();
                    let (untrimmed, provenance, raw_tokens) = if want_tokens {
                        print_c_with_srcmap(prog.arch_mut(), &fd)
                    } else if want_provenance {
                        let (text, provenance) = print_c_with_provenance(prog.arch_mut(), &fd);
                        (text, provenance, Vec::new())
                    } else {
                        (print_c(prog.arch_mut(), &fd), Default::default(), Vec::new())
                    };
                    let pointerargs = prog.arch_mut().print_mut().take_pointer_arguments(&untrimmed);
                    let stdarg = prog.arch_mut().print_mut().take_va_start();
                    let mut warnings = prog.arch_mut().print_mut().take_warnings(&untrimmed);
                    for address in warnings.iter_mut().filter_map(|w| w.address.as_mut()) {
                        *address = prog.output_code_offset(*address);
                    }
                    if let Some(err) = budget.error() {
                        return Err(err.explain().to_string());
                    }
                    let code = untrimmed.trim_matches('\n').to_string();
                    let globals = kuna_decomp::decompile_drive::extract_global_objects(prog.arch());
                    let calls = if want_proto && prog.arch().print().out_lang() == kuna_decomp::kuna_lang::OutLang::C {
                        kuna_decomp::kuna_callprototypes::declarations(prog.arch(), &fd)?
                    } else { Default::default() };
                    let call_declarations = calls.declarations;
                    let registers = if want_proto && prog.arch().print().out_lang() == kuna_decomp::kuna_lang::OutLang::C {
                        let arch = prog.arch();
                        let mut declarations = arch.print().unit_registers().declarations();
                        for r in &mut declarations {
                            if let Some(ty) = arch.pipeline_register_type(&r.name) {
                                r.declaration = kuna_decomp::kuna_wordc::declaration(arch, ty, &r.name);
                            }
                        }
                        declarations
                    } else { Vec::new() };
                    let callwide_prototypes = calls.callwide_prototypes;
                    let viewed_records = kuna_decomp::kuna_structheadless::viewed_records(&fd);
                    let mut variables =
                        if no_vars { Vec::new() } else { extract_variables(prog.arch(), &fd) };
                    // (kuna `structdefs`) The layout side of the same function:
                    // the definitions the preamble just printed above the body,
                    // as records. Empty unless the option is on.
                    let mut types = extract_type_definitions(prog.arch(), &fd);
                    if want_proto {
                        types.extend(kuna_decomp::kuna_callprototypes::type_definitions(prog.arch(), &fd));
                    }
                    let mut stack_objects = if no_vars { Vec::new() } else {
                        kuna_decomp::kuna_stackobjectinfo::extract(prog.arch(), &fd)
                    };
                    for object in &mut stack_objects {
                        for use_ in &mut object.uses {
                            use_.address = prog.output_code_offset(use_.address);
                        }
                    }
                    let var_refs = provenance.apply_to_variables_with_refs(prog.arch(), &fd, &mut variables);
                    let detail = want_tokens.then(|| {
                        Box::new(crate::inspect::FuncDetail::resolve(
                            prog, &fd, &var_refs, &raw_tokens, &untrimmed, &code, &variables,
                        ))
                    });
                    for variable in &mut variables {
                        for address in &mut variable.addresses {
                            *address = prog.output_code_offset(*address);
                        }
                    }
                    // The prototype must be captured HERE (fd is dropped at the
                    // end of the iteration) and inside the same guard (the
                    // declarator walk shares the printer's fail-fast invariants).
                    // A stub's is captured even where the caller wants none: it
                    // names the definition line the stub rule rewrites.
                    let proto = if want_proto || any_args_stub {
                        Some(print_c_prototype(prog.arch_mut(), &fd))
                    } else {
                        None
                    };
                    let mut line_mappings = provenance.line_mappings;
                    for mapping in &mut line_mappings {
                        for address in &mut mapping.addresses {
                            *address = prog.output_code_offset(*address);
                        }
                    }
                    let callee_hints = hints
                        .as_ref()
                        .map(|ctx| ctx.scan(&fd, byte_address))
                        .unwrap_or_default();
                    if budget.spent_in("extracting variables") {
                        return Err(budget.error().map(|e| e.explain().to_string()).unwrap_or_default());
                    }
                    Ok::<_, String>((code, variables, types, (globals, viewed_records, call_declarations, callwide_prototypes, registers), proto, line_mappings, callee_hints, detail, (pointerargs, warnings, stdarg), stack_objects))
                })).unwrap_or_else(|_| {
                    Err(budget.error().map_or_else(
                        || "panic while rendering C / extracting variables".to_string(),
                        |e| e.explain().to_string(),
                    ))
                });
                drop(budget);
                prog.arch_mut().print_mut().restore_line_size(line_size);
                fd.set_display_name(&original_display);
                let ranges = crate::kuna_coverage::output_ranges(prog, &fd);
                let flow = crate::kuna_coverage::output_flow(prog, &fd);
                match rendered {
                    Ok((code, variables, types, (globals, viewed_records, call_declarations, callwide_prototypes, registers), proto, line_mappings, callee_hints, detail, (pointerargs, warnings, stdarg), stack_objects)) => {
                    crate::assertions::verify_printed(prog, &fd, &code, &replayed);
                    if replay {
                        crate::assertions::verify_formats(prog, &fd, &name, single_target);
                    }
                    let (mut code, mut proto, mut detail) = (Some(code), proto, detail);
                    if any_args_stub {
                        let before = code.clone().unwrap_or_default();
                        let void = kuna_decomp::kuna_unitcalls::unknown_stub_params(&mut proto, &mut code);
                        if let (Some(void), Some(detail), Some(after)) = (void, detail.as_mut(), code.as_deref()) {
                            detail.follow_stub_params(&before, void, after);
                        }
                        if !want_proto {
                            proto = None;
                        }
                    }
                    sink(FuncResult {
                        name,
                        address,
                        byte_address,
                        size: size as i64,
                        code,
                        error: None,
                        proto,
                        emitted_c_name: (header_carries_types && prog.arch().print().out_lang() == kuna_decomp::kuna_lang::OutLang::C).then_some(emitted_name),
                        call_declarations,
                        registers,
                        callwide_prototypes,
                        variables,
                        android_calls: None,
                        stack_objects,
                        types,
                        globals,
                        viewed_records,
                        line_mappings,
                        aliases,
                        object_location,
                        callee_hints,
                        ranges,
                        flow: flow.clone(),
                        synth: None,
                        pointerargs,
                        stdarg,
                        input_locked: Some(fd.get_func_proto().is_input_locked()),
                        warnings,
                        detail,
                    })
                    }
                    Err(error) => sink(FuncResult {
                        name,
                        address,
                        byte_address,
                        size: size as i64,
                        code: None,
                        error: Some(error),
                        proto: None,
                        emitted_c_name: None,
                        call_declarations: Vec::new(),
                        registers: Vec::new(),
                        callwide_prototypes: Vec::new(),
                        variables: Vec::new(),
                        types: Vec::new(),
                        android_calls: None,
                        stack_objects: Vec::new(),
                        globals: Vec::new(),
                        viewed_records: Vec::new(),
                        line_mappings: Vec::new(),
                        aliases,
                        object_location,
                        callee_hints: Vec::new(),
                        ranges,
                        flow: flow.clone(),
                        synth: None,
                        pointerargs: None,
                        stdarg: false,
                        input_locked: None,
                        warnings: Vec::new(),
                        detail: None,
                    }),
                }
            }
            Err(e) => sink(FuncResult {
                name,
                address,
                byte_address,
                size: size as i64,
                code: None,
                error: Some(e.explain().to_string()),
                proto: None,
                emitted_c_name: None,
                call_declarations: Vec::new(),
                registers: Vec::new(),
                callwide_prototypes: Vec::new(),
                variables: Vec::new(),
                types: Vec::new(),
                android_calls: None,
                stack_objects: Vec::new(),
                globals: Vec::new(),
                viewed_records: Vec::new(),
                line_mappings: Vec::new(),
                aliases,
                object_location,
                callee_hints: Vec::new(),
                ranges: Vec::new(),
                flow: watch
                    .followed()
                    .map(|graph| crate::kuna_coverage::output_graph(prog, &graph)),
                synth: None,
                pointerargs: None,
                stdarg: false,
                input_locked: None,
                warnings: Vec::new(),
                detail: None,
            }),
        }
    }
    prog.arch_mut().print_mut().options.header_carries_types = previous_header;
    if header_carries_types && preamble {
        prog.arch_mut().print_mut().options.set_struct_defs(true);
    }
}

/// (kuna `protoorder`) Is the park/decline trace on (`KUNA_PROTOORDER_TRACE=1`)?
///
/// A run's accept/decline tally is the evidence an operator (or a sweep) needs
/// to judge what the option actually stated about a binary, and it is not worth
/// a JSON field on every function that does not use it.
fn protoorder_trace() -> bool {
    std::env::var("KUNA_PROTOORDER_TRACE").is_ok_and(|v| v != "0" && !v.is_empty())
}

/// The per-batch facts [`FuncResult::callee_hints`] is filtered against: which
/// addresses are function entries, which of them live in code, and how wide a
/// code pointer is.
///
/// Owned rather than borrowed from the program, so the scan can run inside the
/// render guard while the printer holds `prog` mutably.  Built once per
/// [`decompile_pulled`] call: the entry set is the canonical inventory's address
/// set (`ConsoleProgram::find_entry_at` answers from the same set, but rebuilds
/// the whole inventory on every probe, which a per-constant test cannot afford).
struct CalleeHintContext {
    arm: bool,
    /// Every function-entry address, Thumb-bit normalized and sorted — a whole
    /// image's worth, probed once per constant varnode.
    entries: Vec<u64>,
    /// `(start, end)` of each code range, or empty when the container publishes
    /// none — in which case being a known entry is the whole test.
    code: Vec<(u64, u64)>,
    pointer_size: i32,
}

impl CalleeHintContext {
    fn new(prog: &ConsoleProgram) -> Self {
        let arm = prog.description().starts_with("ARM");
        let normalize = |vma: u64| if arm { vma & !1 } else { vma };
        let mut entries: Vec<u64> = prog.entry_offsets().into_iter().map(normalize).collect();
        entries.sort_unstable();
        entries.dedup();
        // Sections first, segments where the container publishes no section
        // table (a sectionless ELF, the XML corpus loader): the same fallback
        // order the executable-entry filter uses.
        let mut code: Vec<(u64, u64)> = code_ranges(&prog.sections());
        if code.is_empty() {
            code = code_ranges(&prog.segments());
        }
        let pointer_size = prog
            .arch()
            .manage()
            .get_default_code_space()
            .map_or(0, |space| space.get_addr_size() as i32);
        Self { arm, entries, code, pointer_size }
    }

    fn normalize(&self, vma: u64) -> u64 {
        if self.arm {
            vma & !1
        } else {
            vma
        }
    }

    /// Is `vma` a function entry that code could plausibly be reached at?
    fn is_code_entry(&self, vma: u64) -> bool {
        self.entries.binary_search(&vma).is_ok()
            && (self.code.is_empty()
                || self.code.iter().any(|&(start, end)| vma >= start && vma < end))
    }

    /// The hints for one decompiled function: direct-call callees, plus every
    /// constant that names a code entry (an address-taken callee).  `entry` is
    /// the function's own byte address, which is never its own hint.
    fn scan(&self, fd: &Funcdata, entry: u64) -> Vec<u64> {
        let mut out: BTreeSet<u64> = BTreeSet::new();
        for i in 0..fd.num_calls() {
            let spec = fd.get_call_specs(i);
            let Some(op) = fd.obank().get(spec.get_op()) else { continue };
            // A CALLIND's call spec carries a spaceless, invalid entry address.
            if op.code() != OpCode::CPUI_CALL {
                continue;
            }
            let callee = spec.get_entry_address();
            if callee.get_space().is_some() {
                out.insert(self.normalize(callee.get_offset()));
            }
        }
        if self.pointer_size > 0 {
            for id in fd.vbank().iter_loc() {
                let Some(vn) = fd.vbank().get(id) else { continue };
                if !vn.is_constant() || vn.get_size() <= 0 || vn.get_size() > self.pointer_size {
                    continue;
                }
                let vma = self.normalize(vn.get_offset());
                if self.is_code_entry(vma) {
                    out.insert(vma);
                }
            }
        }
        out.remove(&self.normalize(entry));
        out.into_iter().collect()
    }
}

fn code_ranges(spans: &[(u64, u64, u32)]) -> Vec<(u64, u64)> {
    spans
        .iter()
        .filter(|(_, _, flags)| flags & section_flags::CODE != 0)
        .map(|&(vma, size, _)| (vma, vma.saturating_add(size)))
        .collect()
}

/// Render the functions as concatenated C with `// Function:` headers (the human
/// output, mirroring `DecompilationResult.to_c_file`).
pub fn render_c(funcs: &[FuncResult]) -> String {
    let mut out = String::new();
    for f in funcs {
        match (&f.code, &f.error) {
            (Some(code), _) => {
                out.push_str(&format!("// Function: {} @ 0x{:x}\n", f.name, f.address));
                let (before, behind) = kuna_decomp::kuna_wordc::ordered(&f.call_declarations).unwrap_or_default();
                out.push_str(before);
                out.push_str(code);
                out.push_str(behind);
                out.push_str("\n\n");
            }
            (None, Some(err)) => {
                out.push_str(&format!(
                    "// Function: {} @ 0x{:x}  (error: {})\n\n",
                    f.name, f.address, err
                ));
            }
            (None, None) => {}
        }
    }
    out
}

/// (kuna, issue #1971) The folder a per-function export writes its C files into.
pub const FUNCTION_FILES_DIR: &str = "funcs";

/// (kuna, issue #1971) Where a per-function export writes the function at
/// `address`: `funcs/0x<window>/0x<address>.c`, the window being the address
/// rounded down to 64 KiB, so no folder holds more than a 64 KiB stretch of code.
pub fn function_file_path(address: u64) -> String {
    format!("{FUNCTION_FILES_DIR}/0x{:x}/0x{address:x}.c", address & !0xffff)
}

/// (kuna, issue #1971) A per-function export's file for `f`: the `.c` block
/// [`render_c`] writes for it, after an include of the export's header two
/// folders up.
pub fn render_function_file(file_name: &str, f: &FuncResult) -> String {
    format!("#include \"../../{file_name}.h\"\n\n{}", render_c(std::slice::from_ref(f)))
}

// --- .h ------------------------------------------------------------------

/// The include-guard macro: the file name sanitized to `[A-Z0-9_]` + `_H`
/// (a leading digit gets a `_` prefix — a macro name can't start with one).
pub fn sanitize_guard(file_name: &str) -> String {
    let mut s: String = file_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
        .collect();
    if s.chars().next().is_none_or(|c| c.is_ascii_digit()) {
        s.insert(0, '_');
    }
    s.push_str("_H");
    s
}

/// Is the function at `vma` a jump stub: one indirect jump, such as an x86 PLT
/// stub's `jmp [GOT]` or a PE or Mach-O import thunk, perhaps after `endbr64` or
/// `endbr32` (a CET `.plt.sec` stub; GNU ld's `bnd jmp` decodes as one jump)? A
/// stub forwards whatever its caller passes, so in an export one kuna recovered
/// no parameters for takes any. On an AArch64 image an ELF PLT entry the loader
/// named for an import is one too ([`is_aarch64_plt_entry`]). A Mach-O arm64
/// stub (`adrp; ldr x16; br x16`) or an ARM PLT stub (`add; add; ldr pc`) is
/// not, and a direct `jmp` to a decompiled function keeps the parameters
/// recovered for it.
pub fn is_jump_stub(prog: &ConsoleProgram, vma: u64) -> bool {
    prog.lone_jump_target(vma) == Some(None)
        || (prog
            .read_bytes(vma, 4)
            .is_some_and(|b| matches!(b.as_slice(), [0xf3, 0x0f, 0x1e, 0xfa | 0xfb]))
            && prog.lone_jump_target(vma + 4) == Some(None))
        || (prog.arch().archid.starts_with("AARCH64:") && is_aarch64_plt_entry(prog, vma))
}

/// An AArch64 PLT entry the loader named for an import, forwarding through its
/// GOT slot. The loader says which entries are imports; the loader crate says
/// whether the code is a stub that loads its own slot and branches through it
/// ([`aarch64_plt_forwards`]), so the linker's instruction layout stays there.
/// Both are required: the shape alone proves no import, and an import's entry of
/// another shape keeps the parameters recovered for it. AArch64 instructions are
/// little-endian in either data order.
pub fn is_aarch64_plt_entry(prog: &ConsoleProgram, vma: u64) -> bool {
    let is_import_entry = prog.arch().manage().get_default_code_space().is_some_and(|space| {
        let entry = Address::new(std::rc::Rc::clone(space), vma);
        prog.arch().translate().loader_rc().borrow().is_elf_import_entry(&entry)
    });
    is_import_entry
        && aarch64_plt_forwards(vma, |at| {
            prog.read_bytes(at, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        })
}

/// Whether a C render takes the function at `vma` for a stub by its shape: one
/// indirect jump, perhaps after `endbr64` or `endbr32`, as [`is_jump_stub`]
/// takes; an ELF PLT header, the lazy-binding trampoline
/// ([`is_x86_plt_header`]); and on an AArch64 image code shaped as a PLT entry
/// or header ([`is_aarch64_plt_shaped`]). A stub forwards whatever its caller
/// passes, so the render states one whose jump kuna could not follow, and that
/// it recovered no parameters for, as taking any
/// ([`kuna_decomp::kuna_unitcalls::stub_forwards_unknown`]). On other
/// architectures, and for other shapes (a Mach-O arm64 stub, `adrp; ldr x16;
/// br x16`, or an ARM PLT stub, `add; add; ldr pc`), the render asks the
/// decompile instead ([`kuna_decomp::kuna_unitcalls::only_forwards`]). A
/// direct `jmp` to a decompiled function keeps the parameters recovered for it.
///
/// It is wider than [`is_jump_stub`] and [`is_aarch64_plt_entry`]: a PLT header,
/// and AArch64 code by its shape alone, forward their caller's arguments but
/// name no import.
fn forwards_by_shape(prog: &ConsoleProgram, vma: u64) -> bool {
    prog.lone_jump_target(vma) == Some(None)
        || (starts_with_endbr(prog, vma) && prog.lone_jump_target(vma + 4) == Some(None))
        || is_x86_plt_header(prog, vma)
        || (prog.arch().archid.starts_with("AARCH64:") && is_aarch64_plt_shaped(prog, vma))
}

/// A stub on any architecture, whatever its code's shape: the decompile `fd`
/// does nothing but a jump kuna could not follow
/// ([`kuna_decomp::kuna_unitcalls::only_forwards`]), and the image links the
/// function as a stub. It is an ELF PLT entry the loader named for an import
/// (`ObjectLoadImage::is_elf_import_entry`: an ARM, RISC-V or PowerPC PLT or call
/// stub), it lies in an import-stub section (ELF `.plt`, `.plt.got`, `.plt.sec`,
/// `.iplt` or `.MIPS.stubs`; Mach-O `__stubs`, `__auth_stubs` or
/// `__stub_helper`, as [`crate::classify`] names them), or its jump reads a slot
/// of a section the dynamic linker fills (`.got`, `.got.plt`, PowerPC64's
/// `.plt`, Mach-O `__got` and the symbol pointers), as a PLT header or
/// PowerPC64's `__glink_PLTresolve` does. Each hands its caller's arguments on.
/// A thunk through a pointer in the program's own data, or a function that only
/// ends in such a jump, is not one. An entry the image binds to its own export
/// (`kuna_pltlocal`) is left out, as on AArch64 ([`is_aarch64_plt_shaped`]).
fn is_forwarding_stub(prog: &ConsoleProgram, fd: &Funcdata, vma: u64) -> bool {
    const SLOT_SECTIONS: &[&str] =
        &[".got", ".got.plt", ".plt", "__got", "__auth_got", "__la_symbol_ptr", "__nl_symbol_ptr"];
    if !kuna_decomp::kuna_unitcalls::only_forwards(fd)
        || kuna_decomp::kuna_pltlocal::target_of(&prog.arch().plt_local, vma).is_some()
    {
        return false;
    }
    let loader = prog.arch().translate().loader_rc();
    let is_import_entry = prog.arch().manage().get_default_code_space().is_some_and(|space| {
        loader.borrow().is_elf_import_entry(&Address::new(std::rc::Rc::clone(space), vma))
    });
    if is_import_entry {
        return true;
    }
    let sections = loader.borrow().kuna_section_names();
    let section_of = |at: u64| {
        sections.iter().find(|(start, size, _)| at >= *start && at - *start < *size).map(|(_, _, name)| name.as_str())
    };
    let stub_section = section_of(vma).is_some_and(|name| {
        crate::classify::ELF_STUB_SECTIONS.contains(&name) || crate::classify::MACHO_STUB_SECTIONS.contains(&name)
    });
    stub_section
        || kuna_decomp::kuna_unitcalls::forwarded_slot(prog.arch(), fd)
            .and_then(section_of)
            .is_some_and(|name| SLOT_SECTIONS.contains(&name))
}

/// Does the code at `vma` start with `endbr64` or `endbr32`?
fn starts_with_endbr(prog: &ConsoleProgram, vma: u64) -> bool {
    prog.read_bytes(vma, 4)
        .is_some_and(|b| matches!(b.as_slice(), [0xf3, 0x0f, 0x1e, 0xfa | 0xfb]))
}

/// An x86 ELF PLT header, the lazy-binding trampoline at the start of `.plt`:
/// `push [GOT+8]` (`ff 35`, or `ff b3` from `%ebx` in i386 position-independent
/// code), perhaps after `endbr64` or `endbr32`, then one indirect jump through
/// `GOT+16`. A lazily bound stub jumps to it with its caller's arguments still
/// in registers, and the dynamic linker's resolver hands them on, so it takes
/// whatever its caller passed.
fn is_x86_plt_header(prog: &ConsoleProgram, vma: u64) -> bool {
    if !prog.arch().archid.starts_with("x86:") {
        return false;
    }
    let at = if starts_with_endbr(prog, vma) { vma + 4 } else { vma };
    prog.read_bytes(at, 2).is_some_and(|b| matches!(b.as_slice(), [0xff, 0x35 | 0xb3]))
        && prog.lone_jump_target(at + 6) == Some(None)
}

/// AArch64 code shaped as a PLT entry, which loads a GOT slot and branches
/// through it as GNU ld and lld write it ([`aarch64_plt_forwards`], so the
/// linker's instruction layout stays in the loader crate), or as a PLT header,
/// the lazy-binding trampoline, which first pushes `x16` and `x30` (`stp x16,
/// x30, [sp, #-16]!`, perhaps after `bti c`) and is entered with its caller's
/// arguments still in registers. The shape is enough, as x86's one indirect jump
/// is: an import's entry, a function of that shape that jumps through a pointer
/// kuna cannot read (`plt_shaped_aarch64`), and the header all forward what
/// their caller passed. An entry the image binds to its own export
/// (`kuna_pltlocal`) is not taken by the shape: what it forwards is its
/// export's, which gottailcall's bound tail call settles (`kuna_gottailcall`).
/// AArch64 instructions are little-endian in either data order.
fn is_aarch64_plt_shaped(prog: &ConsoleProgram, vma: u64) -> bool {
    const BTI_C: u32 = 0xd503_245f;
    const STP_X16_X30_PUSH: u32 = 0xa9bf_7bf0;
    let word = |at: u64| prog.read_bytes(at, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let mut at = vma;
    if word(at) == Some(BTI_C) && word(at + 4) == Some(STP_X16_X30_PUSH) {
        at += 4;
    }
    if word(at) == Some(STP_X16_X30_PUSH) {
        at += 4;
    }
    aarch64_plt_forwards(at, word) && kuna_decomp::kuna_pltlocal::target_of(&prog.arch().plt_local, vma).is_none()
}

/// (kuna) Every name the type block introduces as a TYPEDEF name.
///
/// C has one ordinary-identifier namespace, so a typedef and a function cannot
/// share a spelling at file scope — and `stat`, `sigaction` and `group` are all
/// three a POSIX struct tag AND a POSIX function. [`build_header`] uses this set
/// to keep the exported header compilable, and to decide which `undefinedN`
/// widths still need a typedef; see there.
///
/// Reads the rendered text rather than the type objects because that is what
/// this composer is handed. It reads statements, not lines, so a typedef that
/// spans lines (`printc::render_type_definitions` writes an enum so) yields its
/// name: comments and preprocessor lines are skipped, a statement ends at a `;`
/// outside every bracket, and the name is pulled out of the declarator (what
/// follows the last `}`, less any `__attribute__` token and its parentheses) by
/// [`declarator_name`].
fn typedef_names(types: &str) -> BTreeSet<String> {
    let lines: Vec<&str> = types.lines().filter(|line| !line.trim_start().starts_with('#')).collect();
    let code = crate::kuna_undefinedwidths::code_text(&lines.join("\n"));
    let mut out = BTreeSet::new();
    let (mut depth, mut start) = (0_i32, 0);
    for (i, c) in code.char_indices() {
        match c {
            '{' | '(' | '[' => depth += 1,
            '}' | ')' | ']' => depth -= 1,
            ';' if depth == 0 => {
                if let Some(name) = typedef_statement_name(&code[start..i]) {
                    out.insert(name);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    out
}

/// The name one statement declares if it is a typedef.
fn typedef_statement_name(statement: &str) -> Option<String> {
    let statement = statement.trim_start();
    let statement = statement.strip_prefix("__extension__").map_or(statement, str::trim_start);
    let rest = statement.strip_prefix("typedef")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let declarator = rest.rfind('}').map_or(rest, |i| &rest[i + 1..]);
    let name = declarator_name(&without_attributes(declarator));
    (!name.is_empty()).then_some(name)
}

/// `text` without each `__attribute__` token and the parenthesized group after
/// it. A longer identifier that contains the spelling is left alone.
fn without_attributes(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("__attribute__") {
        let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let end = at + "__attribute__".len();
        if word(rest[..at].chars().next_back()) || word(rest[end..].chars().next()) {
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        out.push_str(&rest[..at]);
        rest = rest[end..].trim_start();
        if rest.starts_with('(') {
            let mut depth = 0_i32;
            let close = rest.char_indices().find_map(|(i, c)| {
                depth += i32::from(c == '(') - i32::from(c == ')');
                (depth == 0).then_some(i)
            });
            rest = close.map_or("", |i| &rest[i + 1..]);
        }
    }
    out.push_str(rest);
    out
}

/// The identifier a C declarator declares — `X` in `struct X X`, `mystr` in
/// `char *mystr`, but also `buf` in `char buf[8]` and `fn` in `int (*fn)(void)`,
/// which do not END in their own name. `field_decl_text` composes all four
/// shapes, so taking the trailing identifier alone would silently see no name in
/// the last two.
///
/// Walks in from the right: an identifier there IS the name. Otherwise the
/// trailing group is an array bound or a parameter list — drop it and keep
/// walking — unless it is a parenthesized declarator (`(*fn)`, `(*table[4])`),
/// recognised by the leading `*`, in which case the name is inside it. Returns
/// "" for anything it cannot resolve, which callers read as no name.
fn declarator_name(decl: &str) -> String {
    let mut text = decl.trim_end();
    loop {
        let name: String = text
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || !c.is_ascii())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if !name.is_empty() {
            return name;
        }
        let (open, close) = match text.chars().last() {
            Some(']') => ('[', ']'),
            Some(')') => ('(', ')'),
            _ => return String::new(),
        };
        let Some(start) = matching_open(text, open, close) else { return String::new() };
        let inner = text[start + 1..text.len() - 1].trim();
        text = if close == ')' && (inner.starts_with('*') || inner.starts_with('(')) {
            inner
        } else {
            text[..start].trim_end()
        };
    }
}

/// Whether `declaration` declares `name` as an object, not a function. Only the
/// declarator's own name counts: the `feed` of `struct feed *feed(void);` is a
/// tag, and the declaration declares a function. Walks in from the right as
/// [`declarator_name`] does, and notes a parameter list met before the name, so
/// `int f(void)` is a function and `int (*f)(void)` and `int t[4]` are objects.
fn declares_object(declaration: &str, name: &str) -> bool {
    let mut text = declaration.trim().trim_end_matches(';').trim_end();
    let mut parameters = false;
    loop {
        let found: String = text
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || !c.is_ascii())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if !found.is_empty() {
            return found == name && !parameters;
        }
        let (open, close) = match text.chars().last() {
            Some(']') => ('[', ']'),
            Some(')') => ('(', ')'),
            _ => return false,
        };
        let Some(start) = matching_open(text, open, close) else { return false };
        let inner = text[start + 1..text.len() - 1].trim();
        if close == ')' && (inner.starts_with('*') || inner.starts_with('(')) {
            text = inner;
            parameters = false;
        } else {
            parameters |= close == ')';
            text = text[..start].trim_end();
        }
    }
}

/// The byte offset of the `open` matching the `close` that ends `text`, or
/// `None` when the text is unbalanced.
fn matching_open(text: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in text.char_indices().rev() {
        if c == close {
            depth += 1;
        } else if c == open {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// A proven wide call requires one compatible declaration or selected definition.
/// External declaration text differences conservatively refuse the export.
pub fn validate_callwide_header<'a>(
    prelude: &str,
    types: &str,
    results: impl IntoIterator<Item = &'a FuncResult>,
) -> Result<(), String> {
    deferred_callwide_header(prelude, types, results, &BTreeSet::new()).map(|_| ())
}

/// Defer only a compatible raw-word conflict awaiting its selected producer.
pub fn deferred_callwide_header<'a>(
    prelude: &str,
    types: &str,
    results: impl IntoIterator<Item = &'a FuncResult>,
    selected_entries: &BTreeSet<u64>,
) -> Result<BTreeSet<u64>, String> {
    let results: Vec<_> = results.into_iter().collect();
    if !results.iter().any(|r| r.error.is_none() && !r.callwide_prototypes.is_empty()) {
        return Ok(BTreeSet::new());
    }
    let completed: BTreeSet<_> = results.iter().map(|r| r.byte_address).collect();
    let results: Vec<_> = results.into_iter().filter(|r| r.error.is_none()).collect();
    let same = |a: &kuna_decomp::kuna_callwide::ExportPrototype,
                b: &kuna_decomp::kuna_callwide::ExportPrototype| {
        a.name == b.name && a.entry == b.entry && a.signed == b.signed && a.inputs == b.inputs
    };
    let same_words = |a: &kuna_decomp::kuna_callwide::ExportPrototype,
                      b: &kuna_decomp::kuna_callwide::ExportPrototype| {
        a.name == b.name && a.entry == b.entry && a.signed == b.signed && a.inputs.len() == b.inputs.len()
    };
    let mut selected: BTreeMap<String, Vec<&FuncResult>> = BTreeMap::new();
    for result in &results {
        if let Some(proto) = result.proto.as_deref() {
            selected.entry(declarator_name(proto.trim().trim_end_matches(';'))).or_default().push(result);
        }
    }
    let agrees = |a: &kuna_decomp::kuna_callwide::ExportPrototype,
                  b: &kuna_decomp::kuna_callwide::ExportPrototype| {
        same(a, b) || (same_words(a, b) && selected.get(&a.name).is_some_and(|own| {
            own.len() == 1 && own[0].callwide_prototypes.iter().any(|definition| {
                definition.definition && same_words(a, definition)
            })
        }))
    };
    let mut contracts = BTreeMap::new();
    let mut required = BTreeSet::new();
    let mut pending = BTreeSet::new();
    let can_wait = |contract: &kuna_decomp::kuna_callwide::ExportPrototype| {
        selected_entries.contains(&contract.entry) && !completed.contains(&contract.entry)
            && !selected.contains_key(&contract.name)
    };
    for result in &results {
        for contract in &result.callwide_prototypes {
            if let Some(previous) = contracts.insert(contract.name.as_str(), contract) {
                if !agrees(previous, contract) {
                    if same_words(previous, contract) && can_wait(contract) {
                        pending.insert(contract.entry);
                    } else {
                        return Err(format!("callwide export: incompatible contracts for {}", contract.name));
                    }
                }
            }
            if contract.definition {
                if contract.entry != result.byte_address || !result.proto.as_deref().is_some_and(|proto| {
                    declarator_name(proto.trim().trim_end_matches(';')) == contract.name
                }) {
                    return Err(format!("callwide export: missing selected definition for {}", contract.name));
                }
            } else {
                required.insert(contract.name.as_str());
                if !result.call_declarations.iter().any(|decl| {
                    !kuna_decomp::kuna_unitcalls::is_helper(decl)
                        && declarator_name(decl.trim().trim_end_matches(';')) == contract.name
                }) {
                    return Err(format!("callwide export: missing call declaration for {}", contract.name));
                }
            }
        }
    }
    let shadowed: BTreeSet<_> = typedef_names(prelude).into_iter().chain(typedef_names(types)).collect();
    let globals: BTreeSet<_> = results.iter().flat_map(|r| &r.globals).map(|g| g.name.as_str()).collect();
    for name in contracts.keys() {
        if shadowed.contains(*name) {
            return Err(format!("callwide export: {} conflicts with a type name", name));
        }
        if globals.contains(*name) {
            return Err(format!("callwide export: {} conflicts with a data name", name));
        }
        if selected.get(*name).is_some_and(|own| own.len() != 1) {
            return Err(format!("callwide export: multiple selected definitions for {name}"));
        }
    }
    for name in required {
        if let Some(own) = selected.get(name) {
            if own.len() != 1 || !own[0].callwide_prototypes.iter().any(|definition| {
                definition.definition && same_words(contracts[name], definition)
            }) {
                return Err(format!("callwide export: selected definition disagrees for {name}"));
            }
            continue;
        }
        let declarations: BTreeSet<_> = results.iter().flat_map(|r| &r.call_declarations)
            .filter(|decl| !kuna_decomp::kuna_unitcalls::is_helper(decl))
            .filter(|decl| declarator_name(decl.trim().trim_end_matches(';')) == name)
            .map(|decl| decl.trim()).collect();
        if declarations.len() != 1 {
            if declarations.len() > 1 && can_wait(contracts[name]) {
                pending.insert(contracts[name].entry);
            } else {
                return Err(format!("callwide export: external declarations disagree for {name}"));
            }
        }
    }
    Ok(pending)
}

/// `<name>.h`: include guard + recompile prelude + user type definitions +
/// the prototype section (successes in address order; failures as comments).
///
/// A function whose name is also one of the header's typedef names has its
/// prototype COMMENTED OUT rather than declared: `int stat(const char *, stat *)`
/// next to `typedef struct stat stat;` is `error: 'stat' redeclared as a
/// different kind of symbol`, and it takes the declarations after it down with
/// it. The type is the more valuable of the two — every other signature that
/// mentions it depends on it, while the suppressed prototype is one line, still
/// printed verbatim in the comment.
///
/// An import the code reads as an object and also calls with no known prototype
/// keeps both declarations in the disagreement comment, so the object does not
/// hide the call's.
///
/// A C function name claimed by several entries, or also by a data or type
/// declaration, is listed in an address-only comment (complete records, so
/// streamed and parallel exports report the same); the export still completes.
///
/// The type block is filtered by [`prune_unreferenced_synth_types`] first, so a
/// synthesized structure the document no longer names is not declared.
///
/// Each `undefinedN` width the text uses as a type, that no typedef of the
/// prelude or the type block and no enumerator declares, is defined right after
/// the prelude ([`crate::kuna_undefinedwidths`]). It is then a type name like
/// any other: a function of that spelling is kept out the way `stat`'s is.
pub fn build_header(file_name: &str, prelude: &str, types: &str, results: &[FuncResult]) -> Result<String, String> {
    build_header_with_names(file_name, prelude, types, results, &GlobalAliasNames::from_results(results))
}

/// Build a header with name evidence collected before streaming discarded the bodies.
pub fn build_header_with_names(
    file_name: &str,
    prelude: &str,
    types: &str,
    results: &[FuncResult],
    names: &GlobalAliasNames,
) -> Result<String, String> {
    let guard = sanitize_guard(file_name);
    let types = &mark_viewed_records(prune_unreferenced_synth_types(&crate::kuna_calledfields::declare(types, results), results), results);
    validate_callwide_header(prelude, types, results.iter())?;
    let mut globals = String::new();
    for row in global_declarations(results, names, &[prelude, types]) {
        globals.push_str(&row.line);
        globals.push('\n');
    }
    let declared: BTreeSet<String> = typedef_names(prelude).into_iter().chain(typedef_names(types)).collect();
    // The observer holds every record's width evidence (`GlobalAliasNames::observe`
    // scans each function's own text once); a record it never saw is observed here.
    let mut unseen = GlobalAliasNames::default();
    for result in results.iter().filter(|r| !names.saw(r)) {
        unseen.observe(result);
    }
    let mut used = names.widths().clone();
    for (&width, &certain) in unseen.widths() {
        *used.entry(width).or_insert(false) |= certain;
    }
    for text in [types.as_str(), globals.as_str()] {
        crate::kuna_undefinedwidths::uses_kinds(text, &mut used, crate::kuna_undefinedwidths::Context::Declaration);
    }
    // The name a declaration declares, read from its code: a trailing comment
    // (`extern int x; /* also used as: char x */`) is no part of it.
    let name_of = |declaration: &str| {
        declarator_name(crate::kuna_undefinedwidths::code_text(declaration).trim().trim_end_matches(';'))
    };
    let own: BTreeSet<_> = results.iter().filter(|r| r.error.is_none())
        .filter_map(|r| r.proto.as_deref())
        .map(name_of)
        .collect();
    let mut calls: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    // (kuna `wintypes constants`, `kernlog`) The SDK names the bodies print for
    // constants and a kernel module's log-level macros, which the functions'
    // declarations carry as `#define NAME VALUE`.
    let mut constants: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for declaration in results.iter().flat_map(|r| &r.call_declarations) {
        if let Some((name, value)) = declaration.strip_prefix("#define ").and_then(|d| d.split_once(' ')) {
            constants.entry(name).or_default().insert(value);
            continue;
        }
        if kuna_decomp::kuna_unitcalls::is_helper(declaration) { continue; }
        let name = name_of(declaration);
        if !own.contains(&name) {
            calls.entry(name).or_default().insert(declaration.trim());
        }
    }
    for declaration in results.iter().flat_map(|r| &r.call_declarations).map(|d| d.trim()) {
        let Some(import) = declaration.strip_prefix("extern ").filter(|_| kuna_decomp::kuna_unitcalls::is_helper(declaration)) else {
            continue;
        };
        let name = name_of(declaration);
        if let Some(declared) = calls.get_mut(&name).filter(|d| d.iter().any(|d| declares_object(d, &name))) {
            declared.insert(import);
        }
    }
    // The globals the header emits, by name: an `extern` line, or the `#define`
    // of a string view. A global omitted with a comment declares nothing.
    let global_objects: BTreeSet<String> = globals.lines()
        .filter_map(|line| match line.strip_prefix("extern ") {
            Some(declaration) => Some(name_of(declaration)),
            None => line.strip_prefix("#define ")
                .map(|view| view.trim_start().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect()),
        })
        .collect();
    // The objects the header emits as declarations, not every name recorded
    // for one: a function whose prototype is kept, a call target declared once
    // (several signatures for a name emit only a comment), and the globals.
    let type_names = typedef_names(types);
    let objects: BTreeSet<String> = own.iter().filter(|name| !type_names.contains(*name)).cloned()
        .chain(calls.iter().filter(|(name, found)| found.len() == 1 && !type_names.contains(*name)).map(|(name, _)| name.clone()))
        .chain(global_objects.iter().cloned())
        .collect();
    // A width that is certainly a type and shares its name with an emitted
    // global cannot be declared beside it, and the global's uses are already
    // written into the bodies (a streamed export has released them), so the
    // exporter cannot rename the object. It refuses, instead of declaring both.
    for (&width, _) in used.iter().filter(|&(_, &certain)| certain) {
        let name = crate::kuna_undefinedwidths::name(width);
        if global_objects.contains(&name) {
            return Err(format!(
                "undefined-width export: `{name}` is used as a type and is also the name of a global object \
                 the header declares; the object's uses are already written into the function bodies, so it \
                 cannot be renamed here, and a typedef beside it would not compile"
            ));
        }
    }
    // A width with no certain use, only values or ambiguous syntax, is no type
    // when the header declares an object of that name: a typedef would redefine it.
    let used: BTreeSet<u32> = used.into_iter()
        .filter(|&(width, certain)| certain || !objects.contains(&crate::kuna_undefinedwidths::name(width)))
        .map(|(width, _)| width)
        .collect();
    let missing = crate::kuna_undefinedwidths::missing(&used, &declared, &crate::kuna_undefinedwidths::enumerators(types));
    let widths = crate::kuna_undefinedwidths::typedefs(&missing, kuna_decomp::kuna_wordc::is_ccarm_prelude(prelude));
    let mut shadowed = type_names;
    shadowed.extend(missing.iter().map(|&width| crate::kuna_undefinedwidths::name(width)));
    let mut out = String::new();
    out.push_str(&format!("#ifndef {guard}\n#define {guard}\n\n"));
    out.push_str(prelude);
    if names.stdarg() || unseen.stdarg() {
        out.push_str("#include <stdarg.h>\n");
    }
    if !widths.is_empty() {
        out.push_str("\n/* the undefinedN widths the prelude does not define */\n");
        out.push_str(&widths);
    }
    if !types.is_empty() {
        out.push_str("\n/* user-defined types */\n");
        out.push_str(types);
    }
    let conflicts = crate::kuna_projectfunctionnames::conflicts(results, &shadowed);
    if !conflicts.is_empty() {
        out.push_str("\n/* C name conflicts: the generated C does not compile until these are renamed */\n");
        for conflict in conflicts {
            let _ = writeln!(out, "/* {conflict} */");
        }
    }
    if !constants.is_empty() {
        out.push_str(if constants.keys().all(|name| kuna_decomp::kuna_kernlog::is_level_macro(name)) {
            "\n/* the Linux kernel's log-level prefixes the code uses */\n"
        } else {
            "\n/* the Windows SDK's names for constants the code uses */\n"
        });
    }
    for (name, values) in &constants {
        let value = values.iter().next().copied().unwrap_or_default();
        if values.len() > 1 || shadowed.contains(*name) || own.contains(*name) || calls.contains_key(*name) {
            let _ = writeln!(out, "/* {name} is not defined: {} */", values.iter().copied().collect::<Vec<_>>().join(" or "));
        } else {
            let _ = writeln!(out, "#ifndef {name}\n#define {name} {value}\n#endif");
        }
    }
    if !globals.is_empty() {
        out.push_str("\n/* globals the code names by address */\n");
        out.push_str(&globals);
    }
    let data: BTreeSet<_> = results.iter().flat_map(|r| &r.globals).map(|g| g.name.as_str()).collect();
    let taken = |name: &str| own.contains(name) || shadowed.contains(name) || calls.contains_key(name) || data.contains(name);
    let helpers = kuna_decomp::kuna_unitcalls::header_block(
        results.iter().flat_map(|r| &r.call_declarations).map(String::as_str),
        taken,
        kuna_decomp::kuna_wordc::is_ccarm_prelude(prelude),
    );
    let registers = results.iter().filter(|r| r.error.is_none()).flat_map(|r| &r.registers);
    if kuna_decomp::kuna_wordc::is_ccarm_prelude(prelude) {
        let conflicts: BTreeSet<_> = registers.clone().map(|r| r.name.as_str())
            .filter(|name| kuna_decomp::kuna_wordc::entry_input(name) && taken(name)).collect();
        for name in conflicts {
            let _ = writeln!(out, "#error \"{name} is needed for the caller's accumulator guard byte\"");
        }
    }
    let registers = kuna_decomp::kuna_unitregisters::header_block(registers, taken);
    if !calls.is_empty() { out.push_str("\n/* declared call targets */\n"); }
    for (name, declarations) in calls {
        let text = declarations.iter().copied().collect::<Vec<_>>().join(" ");
        let quoted = text.replace("/*", "/ *").replace("*/", "* /");
        if shadowed.contains(&name) {
            let _ = writeln!(out, "/* Call target declaration conflicts with a type: {quoted} */");
        } else if declarations.len() > 1 {
            let _ = writeln!(out, "/* Call target declarations disagree: {quoted} */");
        } else {
            let _ = writeln!(out, "extern {text}");
        }
    }
    out.push_str(&helpers);
    out.push_str(&registers);
    out.push_str("\n/* function prototypes */\n");
    for r in results {
        match (&r.proto, &r.error) {
            (Some(proto), None) if shadowed.contains(r.emitted_c_name.as_deref().unwrap_or(&r.name)) => {
                out.push_str(&format!(
                    "/* `{}` is a type name above; prototype omitted: {} */\n",
                    r.name,
                    proto.trim().replace("/*", "/ *").replace("*/", "* /")
                ));
            }
            (Some(proto), None) => {
                out.push_str(proto);
                if !proto.ends_with('\n') {
                    out.push('\n');
                }
            }
            _ => {
                out.push_str(&format!(
                    "/* {} @ 0x{:x}: decompile failed */\n",
                    r.name, r.address
                ));
            }
        }
    }
    out.push_str(&format!("\n#endif /* {guard} */\n"));
    Ok(out)
}

/// What the header's layout rules read of a batch's globals, made once from
/// the facts of every function: for each address, the names its facts carry
/// once the header's own filter has dropped an agnostic integer placeholder (one
/// that shares its address with a typed integer fact), and the global whose
/// extent reaches over the address, the extent being the widest fact kept. A
/// wide store merged from adjacent fields is a typed fact, so it still counts.
/// [`global_declarations`] reads it to omit a declaration, and
/// [`crate::kuna_globaltypes`] reads the same layout to leave a global alone
/// that the header will omit, so the body rewrite and the header cannot
/// disagree.
pub(crate) struct GlobalLayout {
    at: BTreeMap<(Option<DataSpace>, u64), AddressLayout>,
}

struct AddressLayout {
    names: BTreeSet<String>,
    overlap: Option<String>,
}

/// A memory and an address in it ([`GlobalInfo::place`]).
type Place<'a> = (Option<&'a DataSpace>, u64);

/// Each place's address-taking facts, then its direct accesses.
type AddressFacts<'a> = BTreeMap<Place<'a>, (Vec<&'a GlobalInfo>, Vec<&'a GlobalInfo>)>;

fn address_facts(results: &[FuncResult]) -> AddressFacts<'_> {
    let mut facts = AddressFacts::new();
    for g in results.iter().flat_map(|r| r.globals.iter()) {
        let e = facts.entry(g.place()).or_default();
        if g.direct { e.1.push(g) } else { e.0.push(g) }
    }
    facts
}

impl GlobalLayout {
    pub(crate) fn of(results: &[FuncResult]) -> Self {
        Self::from_addresses(&address_facts(results))
    }

    fn from_addresses(by_addr: &AddressFacts) -> Self {
        let mut at = BTreeMap::new();
        let mut reach: Option<(u64, &str)> = None;
        let mut within = None;
        for (&(space, address), (taken, direct)) in by_addr {
            if std::mem::replace(&mut within, Some(space)) != Some(space) {
                reach = None;
            }
            let integers = direct.iter().any(|g| !g.unknown) && direct.iter().all(|g| g.unknown || g.integer);
            let direct: Vec<&GlobalInfo> =
                direct.iter().copied().filter(|g| !(integers && g.unknown && g.integer)).collect();
            let name = taken.iter().chain(direct.iter()).next().map_or("", |g| g.name.as_str());
            let end = taken.iter().chain(direct.iter()).map(|g| address.saturating_add(g.size.max(1) as u64)).max();
            let end = end.unwrap_or(address).max(address.saturating_add(1));
            let overlap = reach.filter(|&(r, _)| r > address).map(|(_, n)| n).or_else(|| {
                let (t, d) = by_addr.range((space, address.saturating_add(1))..(space, end)).next()?.1;
                t.iter().chain(d.iter()).next().map(|g| g.name.as_str())
            });
            if reach.map_or(true, |(r, _)| end > r) {
                reach = Some((end, name));
            }
            let names = taken.iter().chain(direct.iter()).map(|g| g.name.clone()).collect();
            at.insert((space.cloned(), address), AddressLayout { names, overlap: overlap.map(str::to_string) });
        }
        GlobalLayout { at }
    }

    /// Whether the header declares nothing where `global` is: another global's
    /// extent covers it, or a second name shares it.
    pub(crate) fn omits(&self, global: &GlobalInfo) -> bool {
        self.at.get(&(global.space.clone(), global.address)).is_some_and(|a| a.overlap.is_some() || a.names.len() > 1)
    }
}

/// What the header says of one global.
pub(crate) struct GlobalRow<'a> {
    /// The fact whose declaration it takes, or the first one at the place.
    pub(crate) global: &'a GlobalInfo,
    line: String,
    /// The object it declares, without `extern` or `;`; `None` for a line that
    /// declares no object.
    pub(crate) declared: Option<String>,
}

/// (kuna `globalref`) One `extern` line per global the functions name by address,
/// in address order, including direct scalar reads and writes and (kuna
/// `elemptr`) direct element pointers: a subscript `dat_5068[i]` reads the
/// element its declaration names.
///
/// Each function declares the object at the type IT uses it at, so two
/// functions can disagree, and a function that reads the same `dat_<addr>`
/// directly reads it at the type IT printed. The declaration is what every
/// direct read and write compiles against, so it must never be a scalar of
/// another type than theirs: that would silently change what they compute (a
/// signed compare turned unsigned, a store truncated), where a pointer of the
/// wrong type in an address-taking body is a diagnosed mismatch. The choice:
///
/// * a record or union some function takes the address of, the larger one
///   first: a scalar access of the name does not compile against it;
/// * (kuna `elemptr`) an array some function indexes (`T dat_4020[]`), when no
///   function reads the name directly: an indexed body does not compile
///   against a scalar, and a direct read does not compile against an array.
///   Functions that index it at two element types get nothing, and a comment:
///   a body reads `dat_4020[i]` at the declared element, so either one would
///   change what the other computes (the batch's agreement pass keeps this
///   from happening; a `--jobs` worker cannot see the other functions);
/// * otherwise the one type the direct accesses agree on, where a named
///   object a function uses only in ways any integer of its width serves
///   takes the integer type the other functions' accesses agree on;
/// * otherwise, with direct accesses at two types, nothing, and a comment says so,
///   unless the batch declared the global once first ([`crate::kuna_globaltypes`]),
///   which leaves one direct type; a global it declared by its bytes keeps a
///   comment naming the types its accesses read ([`crate::kuna_globaltypes::note`]);
/// * a name only read and written directly whose bytes another global's
///   overlap gets nothing, and a comment: two declarations would make one
///   storage two objects, so a store through one would never reach the other;
/// * with no direct access, a type over the unknown byte a `void *` use stands
///   for, then the larger object, then the declaration more functions make,
///   then the earlier function.
///
/// Every other type is listed in a comment on the line. So is the place of a
/// global in a memory apart from the code, whose address its name does not give.
pub(crate) fn global_declarations<'a>(
    results: &'a [FuncResult],
    names: &GlobalAliasNames,
    header: &[&str],
) -> Vec<GlobalRow<'a>> {
    let string_views = if names.covers(results) {
        crate::kuna_stringoverlaps::declarations(results.iter().flat_map(|r| r.globals.iter()), names.occupied(), header)
    } else {
        BTreeMap::new()
    };
    let by_addr = address_facts(results);
    let quote = |d: &str| d.replace("/*", "/ *").replace("*/", "* /");
    let mut name_addresses: BTreeMap<&str, BTreeSet<Place>> = BTreeMap::new();
    for g in results.iter().flat_map(|r| r.globals.iter()) {
        name_addresses.entry(&g.name).or_default().insert(g.place());
    }
    let mut out = Vec::new();
    let layout = GlobalLayout::from_addresses(&by_addr);
    for (&(space, address), (taken, direct)) in &by_addr {
        let mut row = |line: String, declared: Option<String>| {
            let facts = || taken.iter().chain(direct.iter()).copied();
            let global = facts().find(|g| declared.as_ref() == Some(&g.declaration)).or_else(|| facts().next());
            out.extend(global.map(|global| GlobalRow { global, line, declared }));
        };
        let integers = direct.iter().any(|g| !g.unknown) && direct.iter().all(|g| g.unknown || g.integer);
        let direct: Vec<&GlobalInfo> =
            direct.iter().copied().filter(|g| !(integers && g.unknown && g.integer)).collect();
        let name = taken.iter().chain(direct.iter()).next().map_or("", |g| g.name.as_str());
        let at = &layout.at[&(space.cloned(), address)];
        let overlap = at.overlap.as_deref();
        let names: BTreeSet<&str> = at.names.iter().map(String::as_str).collect();
        if names.iter().any(|name| name_addresses[name].len() > 1) {
            row(format!("/* Global name denotes multiple storage addresses; declaration omitted: {} */",
                names.iter().map(|name| quote(name)).collect::<Vec<_>>().join(", ")), None);
            continue;
        }
        if names.len() > 1 {
            row(format!("/* Global aliases require shared storage; declarations omitted: {} */",
                names.iter().map(|name| quote(name)).collect::<Vec<_>>().join(", ")), None);
            continue;
        }
        let mut decls: Vec<(&GlobalInfo, usize)> = Vec::new();
        for g in taken.iter().chain(direct.iter()) {
            match decls.iter_mut().find(|(d, _)| d.declaration == g.declaration) {
                Some((_, n)) => *n += 1,
                None => decls.push((g, 1)),
            }
        }
        let best = |pool: &mut dyn Iterator<Item = &(&GlobalInfo, usize)>| -> Option<String> {
            pool.max_by(|(a, an), (b, bn)| (!a.unknown, a.size, *an).cmp(&(!b.unknown, b.size, *bn)).then(std::cmp::Ordering::Greater))
                .map(|(g, _)| g.declaration.clone())
        };
        let mut direct_decls: Vec<&str> = direct.iter().map(|g| g.declaration.as_str()).collect();
        direct_decls.sort_unstable();
        direct_decls.dedup();
        let record = best(&mut decls.iter().filter(|(g, _)| !g.direct && g.aggregate));
        let array = best(&mut decls.iter().filter(|(g, _)| !g.direct && g.declaration.ends_with("[]")));
        let arrays: Vec<String> =
            decls.iter().filter(|(g, _)| g.declaration.ends_with("[]")).map(|(g, _)| quote(&g.declaration)).collect();
        if record.is_none() && direct_decls.is_empty() && arrays.len() > 1 {
            row(format!(
                "/* {} is indexed at two element types, so it is not declared: {} */",
                name,
                arrays.join(", ")
            ), None);
            continue;
        }
        let chosen = match (record, direct_decls.as_slice()) {
            (Some(r), _) => r,
            (None, []) if array.is_some() => array.unwrap_or_default(),
            (None, [one]) if array.is_none() => one.to_string(),
            (None, []) => best(&mut decls.iter()).unwrap_or_default(),
            (None, _) => {
                let all: Vec<String> = decls.iter().map(|(g, _)| quote(&g.declaration)).collect();
                row(format!("/* {} is read at two types, so it is not declared: {} */", name, all.join(", ")), None);
                continue;
            }
        };
        if let Some(other) = overlap.filter(|_| taken.is_empty() && !direct.iter().any(|g| g.elem)) {
            if let Some(declaration) = string_views.get(&(space, address)) {
                let declared = declaration.starts_with("extern ").then_some(chosen);
                row(declaration.clone(), declared);
            } else {
                row(format!("/* {name} is overlapped by {other}, so it is not declared: {} */", quote(&chosen)), None);
            }
            continue;
        }
        let others: Vec<String> =
            decls.iter().filter(|(g, _)| g.declaration != chosen).map(|(g, _)| quote(&g.declaration)).collect();
        let mut notes: Vec<String> = space.map(|space| space.place(address)).into_iter().collect();
        if let Some(note) = direct.iter().find_map(|g| crate::kuna_globaltypes::note(g)) {
            notes.push(quote(&note));
        } else if !others.is_empty() {
            notes.push(format!("also used as: {}", others.join(", ")));
        }
        let line = match notes.is_empty() {
            true => format!("extern {chosen};"),
            false => format!("extern {chosen}; /* {} */", notes.join("; ")),
        };
        row(line, Some(chosen));
    }
    out
}

/// (kuna `structheadless`) Mark the records that a call argument is cast from or
/// to. The callee then accesses the caller's object as another type, and gcc and
/// clang reorder such accesses at -O2 once the call is inlined, unless one of the
/// two types is allowed to alias. The attribute counts only on the definition.
fn mark_viewed_records(types: String, results: &[FuncResult]) -> String {
    let viewed: BTreeSet<&str> = results.iter().flat_map(|r| r.viewed_records.iter().map(String::as_str)).collect();
    if viewed.is_empty() {
        return types;
    }
    let mut out = String::with_capacity(types.len() + 160);
    let mut marking = false;
    for line in types.split_inclusive('\n') {
        let head = line.strip_prefix("struct ").or_else(|| line.strip_prefix("union "));
        if let Some(name) = head.and_then(|l| l.trim_end().strip_suffix(" {")) {
            marking = viewed.contains(name);
        }
        match line.strip_prefix('}').and_then(|l| l.trim_end().strip_suffix(';')).filter(|_| std::mem::take(&mut marking)) {
            Some(rest) => {
                out.push('}');
                out.push_str(rest);
                out.push_str(" KUNA_ALIASED;\n");
            }
            None => out.push_str(line),
        }
    }
    if out.len() == types.len() {
        return types;
    }
    format!("/* a call passes one of these where another type of pointer is expected */\n#if defined(__GNUC__)\n#define KUNA_ALIASED __attribute__((may_alias))\n#else\n#define KUNA_ALIASED\n#endif\n{out}")
}

/// (kuna `structsynth`) Drop the `struct_N` definitions this export does not use.
///
/// The type block is the whole factory in dependency order, and the factory
/// keeps every structure `structsynth` ever minted -- including the ones a later,
/// larger layout superseded, which the ledger never hands out again and the
/// convergence sweep has already moved every reader off. Left in, they are a
/// header that declares more records than the program has: `ls` O2 has 25
/// records and its factory holds 35 definitions.
///
/// The rule is syntactic and therefore safe on a surface where the sweep did not
/// run (the streaming export, which has written a body before a name can be
/// superseded): only `struct_<digits>` is eligible, and one is dropped only when
/// nothing left in the document names it -- no prototype, no body, no exported
/// variable row, and no field of a definition that is itself kept.
///
/// It reads the document once: each result's text and each kept definition's
/// members are split into identifiers once and looked up among the minted
/// names, so the cost grows with the text, not with the text times the number
/// of minted names.
fn prune_unreferenced_synth_types(types: &str, results: &[FuncResult]) -> String {
    let minted: Vec<String> = synth_type_names(types);
    if minted.is_empty() {
        return types.to_string();
    }
    let eligible: std::collections::HashSet<&str> = minted.iter().map(String::as_str).collect();
    let mut keep: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for hay in results.iter().flat_map(type_surfaces) {
        keep.extend(identifiers(hay).filter_map(|w| eligible.get(w).copied()));
    }
    // A kept definition's own fields can name another one.
    let bodies = synth_bodies(types, &eligible);
    let mut pending: Vec<&str> = keep.iter().copied().collect();
    while let Some(kept) = pending.pop() {
        for w in bodies.get(kept).into_iter().flat_map(|b| identifiers(b)) {
            if let Some(&named) = eligible.get(w) {
                if keep.insert(named) {
                    pending.push(named);
                }
            }
        }
    }
    let dropped: std::collections::HashSet<&str> =
        eligible.iter().copied().filter(|n| !keep.contains(n)).collect();
    if dropped.is_empty() {
        return types.to_string();
    }
    let mut out = String::with_capacity(types.len());
    let mut skipping = false;
    let mut just_dropped = false;
    for line in types.lines() {
        if skipping {
            skipping = line.trim() != "};";
            just_dropped = !skipping;
            continue;
        }
        // The blank line that separated the dropped body from the next one.
        if std::mem::take(&mut just_dropped) && line.trim().is_empty() {
            continue;
        }
        let head = line
            .strip_prefix("struct ")
            .and_then(|r| r.strip_suffix(" {"))
            .filter(|n| dropped.contains(n));
        if head.is_some() {
            skipping = true;
            continue;
        }
        let fwd = line
            .strip_prefix("typedef struct ")
            .and_then(|r| r.split_whitespace().next())
            .filter(|n| dropped.contains(n));
        if fwd.is_some() {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Every `struct_<digits>` the rendered type block defines a body for.
fn synth_type_names(types: &str) -> Vec<String> {
    types
        .lines()
        .filter_map(|l| l.strip_prefix("struct ").and_then(|r| r.strip_suffix(" {")))
        .filter(|n| is_synth_name(n))
        .map(str::to_string)
        .collect()
}

/// Is this the `struct_<digits>` spelling `structsynth` mints?
fn is_synth_name(n: &str) -> bool {
    n.strip_prefix("struct_").is_some_and(|d| !d.is_empty() && d.bytes().all(|c| c.is_ascii_digit()))
}

/// The member lines of each of `names`' definitions, excluding the header
/// line: from the first `struct <name> {` to the `};` after it.
fn synth_bodies<'a>(
    types: &'a str,
    names: &std::collections::HashSet<&str>,
) -> std::collections::HashMap<&'a str, &'a str> {
    let ends: Vec<usize> = types.match_indices("\n};").map(|(at, _)| at).collect();
    let mut bodies = std::collections::HashMap::new();
    for (at, head) in types.match_indices("struct ") {
        let rest = &types[at + head.len()..];
        let name = &rest[..rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(rest.len())];
        if !names.contains(name) || !rest[name.len()..].starts_with(" {\n") || bodies.contains_key(name) {
            continue;
        }
        let start = at + head.len() + name.len() + " {\n".len();
        if let Some(&end) = ends.get(ends.partition_point(|&e| e < start)) {
            bodies.insert(name, &types[start..end]);
        }
    }
    bodies
}

/// The whole C identifiers in `hay`, in order.
fn identifiers(hay: &str) -> impl Iterator<Item = &str> {
    hay.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|w| !w.is_empty())
}

// --- .c ------------------------------------------------------------------

/// `<name>.c`: the header include + the exact `decompile-all` concatenated-C
/// rendering (`render_c` — `// Function: <name> @ <addr>` blocks, failures as
/// `(error: …)` comments).
pub fn build_c(file_name: &str, results: &[FuncResult]) -> String {
    format!("#include \"{file_name}.h\"\n\n{}", render_c(results))
}

/// Define the processor state that functions share once, separately from
/// located DATA. A selection gets only the state and objects its functions name.
fn word_data(prog: &mut ConsoleProgram, results: &[FuncResult], selection: bool) -> Result<String, String> {
    if !kuna_decomp::kuna_wordc::applies(prog.arch()) {
        return Ok(String::new());
    }
    let mut out = String::new();
    let mut storage = BTreeMap::new();
    for r in results.iter().filter(|r| r.error.is_none()).flat_map(|r| &r.registers) {
        if !kuna_decomp::kuna_wordc::entry_input(&r.name) && prog.arch().pipeline_register_type(&r.name).is_some() {
            storage.insert(&r.name, &r.declaration);
        }
    }
    if !storage.is_empty() {
        out.push_str("\n/* Processor state shared across functions. Set it before a live entry. */\n");
        if storage.keys().any(|name| matches!(name.as_str(), "ccfg1" | "ccfg2")) {
            out.push_str("/* At reset ccfg1 and ccfg2 are 0x1000 (dynamic mode), not zero. */\n");
        }
        for declaration in storage.values() {
            let _ = writeln!(out, "{declaration};");
        }
    }
    let calls = || results.iter().filter(|r| r.error.is_none()).flat_map(|r| &r.call_declarations).map(String::as_str);
    out.push_str(&kuna_decomp::kuna_codespace::definitions(calls()));
    let data = prog.arch().manage().get_default_data_space().map(|s| s.get_name());
    let globals = || results.iter().filter(|r| r.error.is_none()).flat_map(|r| &r.globals)
        .filter(|g| g.space.as_ref().is_some_and(|space| Some(space.name.as_str()) == data));
    let words = globals().filter(|g| g.direct && g.integer && g.size == 2).map(|g| (g.address, g.name.clone())).collect();
    let functions = results.iter().filter(|r| r.error.is_none())
        .filter_map(|r| {
            let name = declarator_name(r.proto.as_deref()?.trim().trim_end_matches(';'));
            (!name.is_empty()).then_some((r.byte_address, name))
        })
        .collect();
    let named = selection.then(|| globals().map(|g| g.address).collect());
    let data = prog.data_definitions(&functions, named.as_ref(), &words).map_err(|e| e.explain().to_string())?;
    if out.is_empty() { return Ok(data); }
    out.push_str(&data);
    Ok(out)
}

/// The definitions, with their initial values, of the data the program keeps in
/// memories apart from its code ([`crate::kuna_datadefs`]), to follow the
/// functions in `<name>.c`. `prelude`, `types` and `names` are what the header
/// was built from: each object is defined as the header declares it. Empty for
/// a program whose image maps no such memory. A `selection` defines only what its functions
/// name.
pub fn build_data(
    prog: &mut ConsoleProgram,
    prelude: &str,
    types: &str,
    results: &[FuncResult],
    names: Option<&GlobalAliasNames>,
    selection: bool,
) -> Result<String, String> {
    if kuna_decomp::kuna_wordc::applies(prog.arch()) {
        return word_data(prog, results, selection);
    }
    let apart = |r: &FuncResult| r.globals.iter().any(|g| g.space.is_some());
    if !prog.maps_separate_memory() || (selection && !results.iter().any(apart)) {
        return Ok(String::new());
    }
    let observed = names.is_none().then(|| GlobalAliasNames::from_results(results));
    let names = names.or(observed.as_ref()).expect("one of the two");
    let types = prune_unreferenced_synth_types(&crate::kuna_calledfields::declare(types, results), results);
    let rows = global_declarations(results, names, &[prelude, &types]);
    let functions = results
        .iter()
        .filter(|r| r.error.is_none())
        .map(|r| (r.byte_address, r.emitted_c_name.clone().unwrap_or_else(|| r.name.clone())))
        .collect();
    Ok(crate::kuna_datadefs::definitions(prog, &rows, &functions, selection))
}

// --- dat_ collection ------------------------------------------------------

/// The generated data names a text spells ([`kuna_dataspace::parse`]).
pub type DatNames = BTreeSet<kuna_dataspace::Named>;

/// Scan every decompiled function's C for `dat_<hex>` and `dat_<SPACE>_<hex>`
/// tokens — the names the printer generates on the fly
/// (`kuna_decomp::printc::data_name_in`) for data addresses no symbol covers.
/// Hand-rolled (no regex dep): the char before `dat_` must not be an identifier
/// char and the token is the whole identifier, so a user symbol like `dat_foo`
/// or `dat_12x3` is none (one spelled `dat_foo_12` names no memory of the
/// target, and [`emit_data_tail`] drops it).
pub fn collect_dat_addrs(results: &[FuncResult]) -> DatNames {
    fn is_ident(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }
    let mut out = DatNames::new();
    for r in results {
        let Some(code) = &r.code else { continue };
        let b = code.as_bytes();
        let mut i = 0;
        while let Some(pos) = code[i..].find("dat_") {
            let start = i + pos;
            let end = start + b[start..].iter().take_while(|&&b| is_ident(b)).count();
            if start == 0 || !is_ident(b[start - 1]) {
                out.extend(kuna_dataspace::parse(&code[start..end]));
            }
            i = end;
        }
    }
    out
}

// --- .asm ------------------------------------------------------------------

/// Reusable storage for the full-section disassembly sweep.
pub(crate) struct AssemblyScratch {
    pub(crate) mnem: String,
    pub(crate) body: String,
    pub(crate) raw: Vec<u8>,
    line: String,
    db_start: Option<u64>,
    db: Vec<u8>,
}

impl AssemblyScratch {
    pub(crate) fn new() -> Self {
        Self {
            mnem: String::with_capacity(16),
            body: String::with_capacity(64),
            raw: Vec::with_capacity(16),
            line: String::with_capacity(128),
            db_start: None,
            db: Vec::with_capacity(8),
        }
    }

    pub(crate) fn emit_instruction(&mut self, addr: u64, out: &mut String) {
        self.line.clear();
        write!(&mut self.line, "  {addr:08x}: ").unwrap();
        for (idx, &byte) in self.raw.iter().enumerate() {
            if idx != 0 {
                self.line.push(' ');
            }
            push_lower_hex_byte(&mut self.line, byte);
        }
        let raw_width = self.raw.len().saturating_mul(3).saturating_sub(1);
        for _ in raw_width..24 {
            self.line.push(' ');
        }
        self.line.push_str("  ");
        self.line.push_str(&self.mnem);
        for _ in self.mnem.chars().count()..10 {
            self.line.push(' ');
        }
        self.line.push(' ');
        self.line.push_str(&self.body);
        self.line.truncate(self.line.trim_end().len());
        self.line.push('\n');
        out.push_str(&self.line);
    }

    pub(crate) fn push_db(&mut self, addr: u64, byte: u8, out: &mut String) {
        if self.db_start.is_none() {
            self.db_start = Some(addr);
        }
        self.db.push(byte);
        if self.db.len() == 8 {
            self.flush_db(out);
        }
    }

    pub(crate) fn flush_db(&mut self, out: &mut String) {
        let Some(addr) = self.db_start.take() else { return };
        self.line.clear();
        write!(&mut self.line, "  {addr:08x}: db ").unwrap();
        for (idx, &byte) in self.db.iter().enumerate() {
            if idx != 0 {
                self.line.push_str(", ");
            }
            self.line.push_str("0x");
            push_lower_hex_byte(&mut self.line, byte);
        }
        self.line.push('\n');
        out.push_str(&self.line);
        self.db.clear();
    }

    pub(crate) fn emit_unreadable(&mut self, addr: u64, out: &mut String) {
        self.line.clear();
        writeln!(&mut self.line, "  {addr:08x}: db ?? (unreadable)").unwrap();
        out.push_str(&self.line);
    }
}

fn push_lower_hex_byte(out: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push(HEX[(byte >> 4) as usize] as char);
    out.push(HEX[(byte & 0xf) as usize] as char);
}

/// `<name>.asm`: linear sweep of every CODE section with function labels +
/// stack-var comment blocks, then the `; --- data ---` tail (named globals ∪
/// the `dat_<hex>` set, with raw bytes).
///
/// The one-shot form of [`crate::project_stream::AsmSweep`], run to completion
/// with an unbounded budget.
pub fn build_asm(
    prog: &ConsoleProgram,
    results: &[FuncResult],
    dat_addrs: &DatNames,
    file_name: &str,
) -> String {
    let labels = crate::project_stream::asm_labels_from_results(results);
    let sweep = crate::project_stream::AsmSweep::new(prog, file_name, labels);
    finish_asm(prog, sweep, dat_addrs, None)
}

/// (kuna #1978) The `.asm` of a narrowed export: [`build_asm`] with the sweep
/// cut down to the selected functions' code
/// ([`crate::kuna_asmscope::selection_spans`]) and the data tail to the named
/// globals its C names ([`crate::kuna_asmscope::referenced_names`]) or its
/// swept operands point into ([`crate::kuna_asmscope::TailScope`]).
pub fn build_selection_asm(
    prog: &ConsoleProgram,
    results: &[FuncResult],
    dat_addrs: &DatNames,
    file_name: &str,
) -> String {
    let labels = crate::project_stream::asm_labels_from_results(results);
    let spans = crate::kuna_asmscope::selection_spans(prog, results);
    let sweep = crate::project_stream::AsmSweep::over(prog, file_name, labels, spans);
    let mut named = BTreeSet::new();
    crate::kuna_asmscope::referenced_names(results, &mut named);
    finish_asm(prog, sweep, dat_addrs, Some(named))
}

fn finish_asm(
    prog: &ConsoleProgram,
    mut sweep: crate::project_stream::AsmSweep,
    dat_addrs: &DatNames,
    named: Option<BTreeSet<String>>,
) -> String {
    let mut buf: Vec<u8> = Vec::new();
    buf.extend_from_slice(sweep.header_lines().as_bytes());
    while !sweep.step(prog, u64::MAX, &mut buf).expect("a Vec sink cannot fail") {}
    let mut out = String::from_utf8(buf).expect("the sweep emits UTF-8");
    let scope = named
        .map(|names| crate::kuna_asmscope::TailScope { names, operands: sweep.take_operands() });
    emit_data_tail(prog, &prog.sections(), dat_addrs, scope.as_ref(), &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::{
        contains_identifier, mark_viewed_records, prune_unreferenced_synth_types, redo_replaces, AssemblyScratch,
        FuncResult,
    };

    fn global_declarations(results: &[FuncResult]) -> String {
        super::global_declarations(results, &super::GlobalAliasNames::from_results(results), &[])
            .iter()
            .map(|row| format!("{}\n", row.line))
            .collect()
    }

    #[test]
    fn named_globals_do_not_collapse_distinct_storage_or_split_aliases() {
        let mut result = streamed("void sample(void)", "int");
        let object = |name: &str, address| super::GlobalInfo {
            address,
            name: name.into(),
            declaration: format!("unsigned int {name}"),
            size: 4,
            unknown: false,
            direct: true,
            aggregate: false,
            elem: false,
            integer: true,
            read_as: Vec::new(),
            space: None,
        };
        result.globals = vec![object("counter", 0x5000), object("counter", 0x5000)];
        assert_eq!(global_declarations(std::slice::from_ref(&result)), "extern unsigned int counter;\n");
        result.globals.push(object("counter", 0x6000));
        let declarations = global_declarations(std::slice::from_ref(&result));
        assert!(declarations.contains("multiple storage addresses"), "{declarations}");
        assert!(!declarations.contains("extern "), "{declarations}");
        result.globals = vec![object("counter", 0x5000), object("alias", 0x5000)];
        let declarations = global_declarations(&[result]);
        assert!(declarations.contains("aliases require shared storage"), "{declarations}");
        assert!(!declarations.contains("extern "), "{declarations}");
        let mut whole = object("whole", 0x5000);
        whole.size = 8;
        whole.declaration = "unsigned long whole".into();
        let mut result = streamed("void sample(void)", "int");
        result.globals = vec![whole, object("interior", 0x5004)];
        let declarations = global_declarations(&[result]);
        assert!(declarations.contains("overlapped"), "{declarations}");
        assert!(!declarations.contains("extern "), "{declarations}");
    }

    /// Equal addresses and crossing extents in two memories share no storage; one
    /// name in both is still ambiguous.
    #[test]
    fn globals_of_two_memories_are_declared_apart() {
        let object = |name: &str, space: &str, unit: u32| super::GlobalInfo {
            address: 0x30,
            name: name.into(),
            declaration: format!("unsigned short {name}"),
            size: 2,
            unknown: false,
            direct: true,
            aggregate: false,
            elem: false,
            integer: true,
            read_as: Vec::new(),
            space: (!space.is_empty()).then(|| super::DataSpace { name: space.into(), unit }),
        };
        let mut result = streamed("void sample(void)", "int");
        result.globals = vec![object("inside", "INTMEM", 1), object("table", "", 1), object("outside", "WORDS", 2)];
        assert_eq!(
            global_declarations(std::slice::from_ref(&result)),
            "extern unsigned short table;\nextern unsigned short inside; /* INTMEM:0x30 */\n\
             extern unsigned short outside; /* WORDS:0x18 */\n"
        );
        result.globals = vec![object("same", "INTMEM", 1), object("same", "WORDS", 2)];
        let declarations = global_declarations(&[result]);
        assert!(!declarations.contains("extern "), "{declarations}");
        assert_eq!(declarations.matches("multiple storage addresses").count(), 2, "{declarations}");
    }

    #[test]
    fn named_globals_take_the_integer_type_other_functions_read_them_at() {
        let named = |declaration: &str, unknown: bool, integer: bool| super::GlobalInfo {
            address: 0x5000,
            name: "count".into(),
            declaration: declaration.into(),
            size: 8,
            unknown,
            direct: true,
            aggregate: false,
            elem: false,
            integer,
            read_as: Vec::new(),
            space: None,
        };
        let mut agnostic = streamed("void bump(void)", "int");
        agnostic.globals = vec![named("unsigned long count", true, true)];
        let mut signed = streamed("int test(void)", "int");
        signed.globals = vec![named("long count", false, true)];
        let declarations = global_declarations(&[agnostic.clone(), signed]);
        assert_eq!(declarations, "extern long count;\n");
        let mut pointer = streamed("char *name(void)", "int");
        pointer.globals = vec![named("char *count", false, false)];
        let declarations = global_declarations(&[agnostic.clone(), pointer]);
        assert!(declarations.contains("read at two types"), "{declarations}");
        assert!(!declarations.contains("extern "), "{declarations}");
        let declarations = global_declarations(std::slice::from_ref(&agnostic));
        assert_eq!(declarations, "extern unsigned long count;\n");
    }

    #[test]
    fn scalar_global_declarations_keep_conflicting_direct_types_diagnostic() {
        let mut result = streamed("void sample(void)", "int");
        let direct = |ty: &str| super::GlobalInfo {
            address: 0x5000,
            name: "dat_5000".into(),
            declaration: format!("{ty} dat_5000"),
            size: 4,
            unknown: false,
            direct: true,
            aggregate: false,
            elem: false,
            integer: ty != "float",
            read_as: Vec::new(),
            space: None,
        };
        result.globals = vec![direct("unsigned int")];
        assert_eq!(global_declarations(std::slice::from_ref(&result)), "extern unsigned int dat_5000;\n");
        result.globals.push(direct("float"));
        let declarations = global_declarations(&[result]);
        assert!(!declarations.contains("extern "), "{declarations}");
        assert!(declarations.contains("read at two types"), "{declarations}");
        assert!(declarations.contains("unsigned int dat_5000"), "{declarations}");
        assert!(declarations.contains("float dat_5000"), "{declarations}");
    }

    /// Two functions call `field_0x18` with one argument, two call `field_0x20`
    /// with one and with two: the export declares the first field and prints its
    /// calls bare, and leaves the second `void *` with each call cast. The other
    /// recorded sites move with the text.
    #[test]
    fn a_field_is_declared_only_where_every_call_through_it_agrees() {
        use kuna_decomp::kuna_pointerargs::{FieldSite, Name, Position, Record};
        let site = |line, column, field: &str, params: &str| FieldSite {
            record: "struct_0".into(),
            field: field.into(),
            declaration: Some(format!("void (*{field})({params})")),
            position: Position { line, column },
            bare: false,
        };
        let function = |address: u64, code: &str, fields: Vec<FieldSite>| {
            let mut r = streamed("void f(struct_0 *a0);", "struct_0 *");
            r.address = address;
            r.code = Some(code.into());
            let names = vec![Name { text: "v1".into(), position: Position { line: 2, column: 40 }, storage: None, declaration: None }];
            r.pointerargs = Some(Record { entry: ("ram".into(), address), parameters: vec![], calls: vec![], names, fields });
            r
        };
        let first = function(
            0x1000,
            "{\n  (*(void (*)(long))a0->field_0x18)(1); v1 = 0;\n  (*(void (*)(long))a0->field_0x20)(2);\n}",
            vec![site(2, 4, "field_0x18", "long"), site(3, 4, "field_0x20", "long")],
        );
        let second = function(
            0x2000,
            "{\n  (*(void (*)(long))a0->field_0x18)(3); v1 = 0;\n  (*(void (*)(long,long))a0->field_0x20)(4,5);\n}",
            vec![site(2, 4, "field_0x18", "long"), site(3, 4, "field_0x20", "long,long")],
        );
        let types = "typedef struct struct_0 struct_0;\n\nstruct struct_0 {\n    void *field_0x18;\n    void *field_0x20;\n};\n\n";
        let mut results = vec![first.clone(), second.clone()];
        let header = super::build_header("sample", "", types, &results).unwrap();
        assert!(header.contains("    void *field_0x18;\n    void *field_0x20;\n"), "an export that kept its casts declares no field:\n{header}");
        super::reconcile_export(&mut results);
        assert_eq!(
            results[0].code.as_deref(),
            Some("{\n  (*a0->field_0x18)(1); v1 = 0;\n  (*(void (*)(long))a0->field_0x20)(2);\n}")
        );
        assert_eq!(
            results[1].code.as_deref(),
            Some("{\n  (*a0->field_0x18)(3); v1 = 0;\n  (*(void (*)(long,long))a0->field_0x20)(4,5);\n}")
        );
        assert_eq!(results[0].pointerargs.as_ref().unwrap().names[0].position.column, 24);
        let header = super::build_header("sample", "", types, &results).unwrap();
        assert!(header.contains("    void (*field_0x18)(long);\n    void *field_0x20;\n"), "{header}");
        let once = results.clone();
        super::reconcile_export(&mut results);
        assert!(results.iter().zip(&once).all(|(a, b)| a.code == b.code), "a second pass changes nothing");
        assert_eq!(super::build_header("sample", "", types, &results).unwrap(), header);

        // A call whose cast was not recorded, or is not where the record says,
        // states nothing, so the field is not declared.
        let mut unrecorded = second.clone();
        unrecorded.pointerargs.as_mut().unwrap().fields[0].declaration = None;
        let mut drifted = second.clone();
        drifted.pointerargs.as_mut().unwrap().fields[0].position.column = 5;
        for other in [unrecorded, drifted] {
            let mut results = vec![first.clone(), other];
            super::reconcile_export(&mut results);
            assert_eq!(results[0].code, first.code);
            assert_eq!(results[1].code, second.code);
            assert!(!super::build_header("sample", "", types, &results).unwrap().contains("(*field_"));
        }
    }

    /// `mode` is a `short` to `quarter` and an `unsigned short` to `scaled` and
    /// `set_mode`: the header declares it `unsigned short`, and `quarter` reads
    /// the same bytes as a `short`. Its pointer-argument sites move with the text.
    #[test]
    fn a_global_read_at_two_types_is_declared_once_and_cast_where_it_differs() {
        use kuna_decomp::kuna_pointerargs::{Call, Kind, Name, Position, Record, Site};
        let global = |ty: &str| super::GlobalInfo {
            address: 0x5000,
            name: "mode".into(),
            declaration: format!("{ty} mode"),
            size: 2,
            unknown: false,
            direct: true,
            aggregate: false,
            elem: false,
            integer: true,
            read_as: Vec::new(),
            space: None,
        };
        let at = |line, column, ty: &str| Name {
            text: "mode".into(),
            position: Position { line, column },
            storage: Some(0x5000),
            declaration: Some(format!("{ty} mode")),
        };
        let call = |column, expression: &str| Call {
            callee: ("ram".into(), 0x4000),
            index: 0,
            storage: (("register".into(), 0x38), 8),
            actual: "long *".into(),
            position: Position { line: 3, column },
            expression: expression.into(),
            site: if expression.starts_with('&') { Site::AddressOf } else { Site::Value(Kind::Integer) },
        };
        let function = |address: u64, code: &str, ty: &str, names: Vec<Name>, calls: Vec<Call>| {
            let mut r = streamed("void f(void);", "long");
            r.address = address;
            r.code = Some(code.into());
            r.globals = vec![global(ty)];
            r.pointerargs = Some(Record { entry: ("ram".into(), address), parameters: vec![], calls, names, fields: vec![] });
            r
        };
        let quarter = function(
            0x1000,
            "int quarter(void)\n{\n  sink(mode,&v1);\n  return mode / 4 + mode;\n}",
            "short",
            vec![at(3, 7, "short"), at(4, 9, "short"), at(4, 20, "short")],
            vec![call(7, "mode"), call(12, "&v1")],
        );
        let scaled = function(0x2000, "unsigned int scaled(void)\n{\n  return mode >> 2;\n}", "unsigned short", vec![at(3, 9, "unsigned short")], vec![]);
        let set = function(0x3000, "void set_mode(unsigned short a0)\n{\n  mode = a0;\n}", "unsigned short", vec![at(3, 2, "unsigned short")], vec![]);
        let mut results = vec![quarter, scaled.clone(), set.clone()];
        crate::kuna_globaltypes::reconcile(&mut results);
        assert_eq!(
            results[0].code.as_deref(),
            Some("int quarter(void)\n{\n  sink((*(short *)&mode),&v1);\n  return (*(short *)&mode) / 4 + (*(short *)&mode);\n}")
        );
        let record = results[0].pointerargs.as_ref().unwrap();
        assert_eq!((record.calls[0].position.column, record.calls[0].expression.as_str()), (7, "(*(short *)&mode)"));
        assert_eq!((record.calls[1].position.column, record.calls[1].expression.as_str()), (25, "&v1"));
        assert_eq!(results[1].code, scaled.code);
        assert_eq!(results[2].code, set.code);
        assert!(results.iter().all(|r| r.globals == vec![global("unsigned short")]));
        assert_eq!(global_declarations(&results), "extern unsigned short mode;\n");
        let once = results.clone();
        crate::kuna_globaltypes::reconcile(&mut results);
        assert!(results.iter().zip(&once).all(|(a, b)| a.code == b.code), "a second pass changes nothing");
    }

    /// A global is left undeclared, and no text changes, when its functions use
    /// it at two widths, a function has no record of its access, or a recorded
    /// site no longer spells its name, has no type it may take, or was not
    /// resolved to it.
    #[test]
    fn a_global_that_cannot_be_cast_everywhere_is_left_undeclared() {
        use kuna_decomp::kuna_pointerargs::{Name, Position, Record};
        let global = |ty: &str| super::GlobalInfo {
            address: 0x5000,
            name: "mode".into(),
            declaration: format!("{ty} mode"),
            size: 2,
            unknown: false,
            direct: true,
            aggregate: false,
            elem: false,
            integer: true,
            read_as: Vec::new(),
            space: None,
        };
        let function = |code: &str, types: &[&str], column| {
            let mut r = streamed("void f(void);", "long");
            r.code = Some(code.into());
            r.globals = types.iter().map(|ty| global(ty)).collect();
            let names = vec![Name {
                text: "mode".into(),
                position: Position { line: 1, column },
                storage: Some(0x5000),
                declaration: types.first().map(|ty| format!("{ty} mode")),
            }];
            r.pointerargs = Some(Record { entry: ("ram".into(), 0x1000), parameters: vec![], calls: vec![], names, fields: vec![] });
            r
        };
        let mut wide = function("w = mode;", &["unsigned int"], 4);
        wide.globals[0].size = 4;
        let unrecorded = |code: &str, ty: &str| {
            let mut r = function(code, &[ty], 4);
            r.pointerargs = None;
            r
        };
        let untyped = |code: &str, ty: &str| {
            let mut r = function(code, &[ty], 4);
            if let Some(record) = r.pointerargs.as_mut() {
                record.names[0].declaration = None;
            }
            r
        };
        let retyped = |code: &str, ty: &str, emitted: &str| {
            let mut r = function(code, &[ty], 4);
            if let Some(record) = r.pointerargs.as_mut() {
                record.names[0].declaration = Some(format!("{emitted} mode"));
            }
            r
        };
        let shadowed = |code: &str, ty: &str| {
            let mut r = function(code, &[ty], 4);
            if let Some(record) = r.pointerargs.as_mut() {
                record.names[0].storage = None;
            }
            r
        };
        for results in [
            vec![function("x = mode;", &["short"], 3), function("y = mode;", &["unsigned short"], 4), function("z = mode;", &["unsigned short"], 4)],
            vec![wide, function("y = mode;", &["unsigned short"], 4), function("z = mode;", &["unsigned short"], 4)],
            // A function that already has the chosen type but no record of its access.
            vec![function("x = mode;", &["short"], 4), function("y = mode;", &["unsigned short"], 4), unrecorded("z = mode;", "unsigned short")],
            // A site with no emitted type, and one emitted at a type the summary does not hold.
            vec![function("x = mode;", &["short"], 4), function("y = mode;", &["unsigned short"], 4), untyped("z = mode;", "short")],
            vec![function("x = mode;", &["short"], 4), function("y = mode;", &["unsigned short"], 4), retyped("z = mode;", "short", "int")],
            // The same two for a pair the bytes declare: a typed function's site
            // with no type, and a site at a type no function's facts hold.
            vec![function("x = mode;", &["float"], 4), function("y = mode;", &["unsigned int"], 4), untyped("z = mode;", "unsigned int")],
            vec![function("x = mode;", &["float"], 4), function("y = mode;", &["unsigned int"], 4), retyped("z = mode;", "unsigned int", "int")],
            // A token spelled like the global that the render did not resolve to it.
            vec![function("x = mode;", &["short"], 4), function("y = mode;", &["unsigned short"], 4), shadowed("z = mode;", "unsigned short")],
        ] {
            let mut after = results.clone();
            crate::kuna_globaltypes::reconcile(&mut after);
            assert!(after.iter().zip(&results).all(|(a, b)| a.code == b.code && a.globals == b.globals));
            assert!(global_declarations(&after).contains("read at two types"));
        }
    }

    /// `name` declared at `ty`, a type spelled without a name: `float`,
    /// `char *` or `int (*)(int)`.
    fn declare(ty: &str, name: &str) -> String {
        match ty.split_once("(*)") {
            Some((head, tail)) => format!("{head}(*{name}){tail}"),
            None if ty.ends_with('*') => format!("{ty}{name}"),
            None => format!("{ty} {name}"),
        }
    }

    /// What the two-type pass may change in each result: its text and globals.
    fn texts_and_globals(results: &[FuncResult]) -> Vec<(Option<String>, Vec<super::GlobalInfo>)> {
        results.iter().map(|r| (r.code.clone(), r.globals.clone())).collect()
    }

    /// A result of `code` whose `globals` hold `name` at each of `facts`
    /// (`(type, unknown)`), the global being `size` bytes at `0x5000`, and
    /// whose record holds a token of it at each `(line, column, type)`.
    fn global_user(
        name: &str,
        size: i64,
        code: &str,
        facts: &[(&str, bool)],
        tokens: &[(usize, usize, Option<&str>)],
    ) -> FuncResult {
        use kuna_decomp::kuna_pointerargs::{Name, Position, Record};
        let mut r = streamed("void f(void);", "long");
        r.code = Some(code.into());
        r.globals = facts
            .iter()
            .map(|&(ty, unknown)| super::GlobalInfo {
                address: 0x5000,
                name: name.into(),
                declaration: declare(ty, name),
                size,
                unknown,
                direct: true,
                aggregate: false,
                elem: false,
                integer: !ty.contains('*') && !ty.contains('(') && !ty.contains("float") && !ty.contains("double"),
                read_as: Vec::new(),
                space: None,
            })
            .collect();
        let names = tokens
            .iter()
            .map(|&(line, column, ty)| Name {
                text: name.into(),
                position: Position { line, column },
                storage: Some(0x5000),
                declaration: ty.map(|ty| declare(ty, name)),
            })
            .collect();
        r.pointerargs = Some(Record { entry: ("ram".into(), 0x1000), parameters: vec![], calls: vec![], names, fields: vec![] });
        r
    }

    /// libtiff's `Fltsize` kind: `level` is a `float` to `doubled` and the
    /// `unsigned int` of its bits to `bits` and `set_bits`, a pair C does not
    /// let alias. It is declared by its four bytes; every access reads or
    /// writes them at the type it printed, `set_bits` storing through its cast,
    /// and the header's comment says which types and that rebuilding needs
    /// `-fno-strict-aliasing`.
    #[test]
    fn a_global_read_as_a_float_and_as_its_bits_is_declared_by_its_bytes() {
        let float = Some("float");
        let bits = Some("unsigned int");
        let mut results = vec![
            global_user("level", 4, "float doubled(void)\n{\n  return level + level;\n}", &[("float", false)], &[(3, 9, float), (3, 17, float)]),
            global_user("level", 4, "unsigned long bits(void)\n{\n  return (unsigned long)level / 3;\n}", &[("unsigned int", false)], &[(3, 24, bits)]),
            global_user("level", 4, "void set_bits(unsigned int a0)\n{\n  level = a0;\n}", &[("unsigned int", false)], &[(3, 2, bits)]),
        ];
        crate::kuna_globaltypes::reconcile(&mut results);
        let code: Vec<&str> = results.iter().map(|r| r.code.as_deref().unwrap_or_default()).collect();
        assert_eq!(
            code,
            [
                "float doubled(void)\n{\n  return (*(float *)&level) + (*(float *)&level);\n}",
                "unsigned long bits(void)\n{\n  return (unsigned long)(*(unsigned int *)&level) / 3;\n}",
                "void set_bits(unsigned int a0)\n{\n  (*(unsigned int *)&level) = a0;\n}",
            ]
        );
        for result in &results {
            let [global] = result.globals.as_slice() else { panic!("{:?}", result.globals) };
            assert_eq!(global.declaration, "undefined4 level");
            assert_eq!(global.read_as, ["float level", "unsigned int level"]);
        }
        assert_eq!(
            global_declarations(&results),
            "extern undefined4 level; /* level is read at two types (float, unsigned int): declared by its 4 bytes, \
             each access cast to the type it reads; rebuilding needs -fno-strict-aliasing */\n"
        );
        let once = texts_and_globals(&results);
        crate::kuna_globaltypes::reconcile(&mut results);
        assert_eq!(texts_and_globals(&results), once, "a second pass changes nothing");
    }

    /// `handler` is a function pointer to `fire`, which calls through it, and
    /// an integer to `set_handler`, which stores one, `armed`, which compares
    /// it with zero, and `tag`, which shifts it. It is declared by its eight
    /// bytes: the call goes through the slot read as the pointer, the store
    /// writes the slot as the integer, and `armed`'s compare, which any integer
    /// of the width serves, keeps its text.
    #[test]
    fn a_function_pointer_slot_read_as_an_integer_is_declared_by_its_bytes() {
        let pointer = Some("int (*)(int)");
        let integer = Some("unsigned long");
        let mut results = vec![
            global_user(
                "handler",
                8,
                "int fire(int a0)\n{\n  int v1; // eax\n  \n  v1 = (*handler)(a0 + 1);\n  return v1 * 3;\n}",
                &[("int (*)(int)", false)],
                &[(5, 9, pointer)],
            ),
            global_user("handler", 8, "void set_handler(unsigned long a0)\n{\n  handler = a0;\n}", &[("unsigned long", false)], &[(3, 2, integer)]),
            global_user("handler", 8, "bool armed(void)\n{\n  return handler != 0;\n}", &[("unsigned long", true)], &[(3, 9, None)]),
            global_user("handler", 8, "unsigned long tag(void)\n{\n  return handler >> 4;\n}", &[("unsigned long", false)], &[(3, 9, integer)]),
        ];
        let armed = results[2].code.clone();
        crate::kuna_globaltypes::reconcile(&mut results);
        assert_eq!(
            results[0].code.as_deref(),
            Some("int fire(int a0)\n{\n  int v1; // eax\n  \n  v1 = (*(*(int (*(*))(int))&handler))(a0 + 1);\n  return v1 * 3;\n}")
        );
        assert_eq!(results[1].code.as_deref(), Some("void set_handler(unsigned long a0)\n{\n  (*(unsigned long *)&handler) = a0;\n}"));
        assert_eq!(results[2].code, armed);
        assert_eq!(results[3].code.as_deref(), Some("unsigned long tag(void)\n{\n  return (*(unsigned long *)&handler) >> 4;\n}"));
        assert_eq!(
            global_declarations(&results),
            "extern undefined8 handler; /* handler is read at two types (int (*)(int), unsigned long): declared by its 8 bytes, \
             each access cast to the type it reads; rebuilding needs -fno-strict-aliasing */\n"
        );
    }

    /// One function that writes `level` as an `unsigned int` and reads it as a
    /// `float` is cast at each access, as two functions would be: each cast is
    /// the type its own token was recorded at. A function that reads `mode` as
    /// `short` and as `unsigned short` gets its two bytes, and no flag, since
    /// either type may access them.
    #[test]
    fn a_function_that_reads_a_global_at_two_types_is_cast_at_each() {
        let mut results = vec![global_user(
            "level",
            4,
            "float store_then_double(unsigned int a0)\n{\n  level = a0;\n  sink();\n  return level + level;\n}",
            &[("unsigned int", false), ("float", false)],
            &[(3, 2, Some("unsigned int")), (5, 9, Some("float")), (5, 17, Some("float"))],
        )];
        crate::kuna_globaltypes::reconcile(&mut results);
        assert_eq!(
            results[0].code.as_deref(),
            Some("float store_then_double(unsigned int a0)\n{\n  (*(unsigned int *)&level) = a0;\n  sink();\n  return (*(float *)&level) + (*(float *)&level);\n}")
        );
        assert!(global_declarations(&results).starts_with("extern undefined4 level; /* level is read at two types (float, unsigned int)"));
        let mut results = vec![global_user(
            "mode",
            2,
            "int quarter(void)\n{\n  return mode / 4 + (mode >> 2);\n}",
            &[("short", false), ("unsigned short", false)],
            &[(3, 9, Some("short")), (3, 21, Some("unsigned short"))],
        )];
        crate::kuna_globaltypes::reconcile(&mut results);
        assert_eq!(
            results[0].code.as_deref(),
            Some("int quarter(void)\n{\n  return (*(short *)&mode) / 4 + ((*(unsigned short *)&mode) >> 2);\n}")
        );
        assert_eq!(
            global_declarations(&results),
            "extern undefined2 mode; /* mode is read at two types (short, unsigned short): declared by its 2 bytes, \
             each access cast to the type it reads */\n"
        );
    }

    /// Two types of one width that C does not let alias take the bytes, and
    /// the comment asks for `-fno-strict-aliasing`. (A pair it lets alias
    /// takes the bytes only when one function reads both, above, and then
    /// needs no flag.)
    #[test]
    fn the_bytes_take_every_pair_the_vote_cannot_and_name_the_flag_per_global() {
        for (types, declaration, flag) in [
            (["float", "unsigned int", "unsigned int"], "undefined4 mode", true),
            (["int", "unsigned int", "float"], "undefined4 mode", true),
            (["long", "long long", "long long"], "undefined8 mode", true),
            (["char *", "unsigned long", "unsigned long"], "undefined8 mode", true),
            (["double", "unsigned long", "long"], "undefined8 mode", true),
        ] {
            let size = if declaration.starts_with("undefined8") { 8 } else { 4 };
            let mut results: Vec<FuncResult> = types
                .iter()
                .map(|&ty| global_user("mode", size, "x = mode;", &[(ty, false)], &[(1, 4, Some(ty))]))
                .collect();
            crate::kuna_globaltypes::reconcile(&mut results);
            let header = global_declarations(&results);
            assert!(header.starts_with(&format!("extern {declaration}; /* mode is read at ")), "{types:?}: {header}");
            assert_eq!(header.contains("-fno-strict-aliasing"), flag, "{types:?}: {header}");
            for (result, ty) in results.iter().zip(types) {
                let pointer = if ty.ends_with('*') { format!("{ty}*") } else { format!("{ty} *") };
                assert_eq!(result.code.as_deref(), Some(format!("x = (*({pointer})&mode);").as_str()), "{types:?}");
            }
        }
    }

    /// A global of a width no integer has is declared as an array of its bytes,
    /// `undefined1 big[16]`, which only a cast access can read; so a function
    /// whose read any integer would serve, and which has no type of its own to
    /// cast to, leaves it undeclared.
    #[test]
    fn a_global_of_another_width_is_declared_as_an_array_of_its_bytes() {
        let wide = |code: &str, ty: &str| global_user("big", 16, code, &[(ty, false)], &[(1, 4, Some(ty))]);
        let mut results = vec![wide("x = big;", "long double"), wide("y = big;", "unsigned __int128")];
        crate::kuna_globaltypes::reconcile(&mut results);
        assert_eq!(results[0].code.as_deref(), Some("x = (*(long double *)&big);"));
        assert_eq!(results[1].code.as_deref(), Some("y = (*(unsigned __int128 *)&big);"));
        assert_eq!(
            global_declarations(&results),
            "extern undefined1 big[16]; /* big is read at two types (long double, unsigned __int128): declared by its 16 bytes, \
             each access cast to the type it reads; rebuilding needs -fno-strict-aliasing */\n"
        );
        let mut results = vec![
            wide("x = big;", "long double"),
            wide("y = big;", "unsigned __int128"),
            global_user("big", 16, "z = big;", &[("unsigned __int128", true)], &[(1, 4, None)]),
        ];
        let before = texts_and_globals(&results);
        crate::kuna_globaltypes::reconcile(&mut results);
        assert_eq!(texts_and_globals(&results), before);
        assert!(global_declarations(&results).contains("big is read at two types, so it is not declared"));
    }

    /// `dat_5000` read as `long` and `unsigned long` would be cast, but a direct
    /// `dat_5004` lies inside its eight bytes, so the header omits it: the text
    /// and the recorded types stay as they were.
    #[test]
    fn a_global_the_header_omits_for_overlap_is_not_rewritten() {
        use kuna_decomp::kuna_pointerargs::{Name, Position, Record};
        let global = |address: u64, ty: &str, size: i64| super::GlobalInfo {
            address,
            name: format!("dat_{address:x}"),
            declaration: format!("{ty} dat_{address:x}"),
            size,
            unknown: false,
            direct: true,
            aggregate: false,
            elem: false,
            integer: true,
            read_as: Vec::new(),
            space: None,
        };
        let function = |ty: &str, extra: Option<super::GlobalInfo>| {
            let mut r = streamed("void f(void);", "long");
            r.code = Some("x = dat_5000;".into());
            r.globals = vec![global(0x5000, ty, 8)];
            r.globals.extend(extra);
            let names = vec![Name {
                text: "dat_5000".into(),
                position: Position { line: 1, column: 4 },
                storage: Some(0x5000),
                declaration: Some(format!("{ty} dat_5000")),
            }];
            r.pointerargs = Some(Record { entry: ("ram".into(), 0x1000), parameters: vec![], calls: vec![], names, fields: vec![] });
            r
        };
        let results = vec![
            function("long", Some(global(0x5004, "int", 4))),
            function("unsigned long", None),
            function("unsigned long", None),
        ];
        let mut after = results.clone();
        crate::kuna_globaltypes::reconcile(&mut after);
        assert!(after.iter().zip(&results).all(|(a, b)| a.code == b.code && a.globals == b.globals));
        let header = global_declarations(&after);
        assert!(!header.contains("extern "), "{header}");
    }

    /// The header drops an eight-byte agnostic placeholder at `0x5000` only where
    /// a typed integer fact shares the address, and the pass reads the same
    /// layout. With a typed `int` at `0x5000` the placeholder goes, the extent
    /// ends at `0x5004`, and the `short` / `unsigned short` pair at `0x5004` is
    /// reconciled and declared. With the placeholder alone its eight bytes stay,
    /// cover `0x5004`, and the pair keeps its text and its header comment.
    #[test]
    fn an_agnostic_placeholder_blocks_a_pair_only_where_the_header_keeps_it() {
        use kuna_decomp::kuna_pointerargs::{Name, Position, Record};
        let fact = |address: u64, ty: &str, size: i64, unknown: bool| super::GlobalInfo {
            address,
            name: format!("dat_{address:x}"),
            declaration: format!("{ty} dat_{address:x}"),
            size,
            unknown,
            direct: true,
            aggregate: false,
            elem: false,
            integer: true,
            read_as: Vec::new(),
            space: None,
        };
        let function = |pair: &str, with: Vec<super::GlobalInfo>| {
            let mut r = streamed("void f(void);", "long");
            r.code = Some("x = dat_5004;".into());
            r.globals = with;
            r.globals.push(fact(0x5004, pair, 2, false));
            let names = vec![Name {
                text: "dat_5004".into(),
                position: Position { line: 1, column: 4 },
                storage: Some(0x5004),
                declaration: Some(format!("{pair} dat_5004")),
            }];
            r.pointerargs = Some(Record { entry: ("ram".into(), 0x1000), parameters: vec![], calls: vec![], names, fields: vec![] });
            r
        };
        let placeholder = fact(0x5000, "unsigned long long", 8, true);
        let typed = fact(0x5000, "int", 4, false);
        let results = vec![
            function("short", vec![typed.clone(), placeholder.clone()]),
            function("unsigned short", vec![]),
            function("unsigned short", vec![]),
        ];
        let mut after = results.clone();
        crate::kuna_globaltypes::reconcile(&mut after);
        assert_eq!(after[0].code.as_deref(), Some("x = (*(short *)&dat_5004);"));
        let header = global_declarations(&after);
        assert!(header.contains("extern unsigned short dat_5004;"), "{header}");
        assert!(header.contains("extern int dat_5000;"), "{header}");
        assert!(!header.contains("overlapped"), "{header}");
        let results = vec![
            function("short", vec![placeholder]),
            function("unsigned short", vec![]),
            function("unsigned short", vec![]),
        ];
        let mut after = results.clone();
        crate::kuna_globaltypes::reconcile(&mut after);
        assert!(after.iter().zip(&results).all(|(a, b)| a.code == b.code && a.globals == b.globals));
        let header = global_declarations(&after);
        assert!(!header.contains("extern unsigned short dat_5004;"), "{header}");
        assert!(header.contains("dat_5004"), "{header}");
    }

    #[test]
    fn a_global_read_as_signed_and_unsigned_of_one_rank_is_the_only_pair_reconciled() {
        for (a, b, ok) in [
            ("short", "unsigned short", true),
            ("int", "unsigned int", true),
            ("long", "unsigned long", true),
            ("char", "unsigned char", true),
            ("signed char", "char", true),
            ("unsigned long long", "long long", true),
            ("float", "unsigned int", false),
            ("double", "unsigned long", false),
            ("long", "long long", false),
            ("int", "short", false),
            ("char *", "long", false),
            ("const int", "unsigned int", false),
        ] {
            let rank = |ty: &str| crate::kuna_globaltypes::alias_rank(&format!("{ty} v"), "v");
            assert_eq!(rank(a).is_some() && rank(a) == rank(b), ok, "{a} and {b}");
        }
    }

    #[test]
    fn a_placeholder_read_yields_to_the_one_typed_read_without_casts() {
        use kuna_decomp::kuna_pointerargs::{Name, Position, Record};
        let function = |code: &str, ty: &str, unknown: bool| {
            let mut r = streamed("void f(void);", "long");
            r.code = Some(code.into());
            r.globals = vec![super::GlobalInfo {
                address: 0x5000,
                name: "mode".into(),
                declaration: format!("{ty} mode"),
                size: 2,
                unknown,
                direct: true,
                aggregate: false,
                elem: false,
                integer: true,
                read_as: Vec::new(),
                space: None,
            }];
            let names = vec![Name {
                text: "mode".into(),
                position: Position { line: 1, column: 4 },
                storage: Some(0x5000),
                declaration: (!unknown).then(|| format!("{ty} mode")),
            }];
            r.pointerargs = Some(Record { entry: ("ram".into(), 0x1000), parameters: vec![], calls: vec![], names, fields: vec![] });
            r
        };
        let results = vec![
            function("x = mode;", "unsigned short", true),
            function("y = mode;", "unsigned short", true),
            function("z = mode;", "short", false),
        ];
        let mut after = results.clone();
        crate::kuna_globaltypes::reconcile(&mut after);
        assert!(after.iter().zip(&results).all(|(a, b)| a.code == b.code && a.globals == b.globals));
        assert!(global_declarations(&after).contains("extern short mode;\n"), "{}", global_declarations(&after));
    }

    #[test]
    fn overlapping_direct_globals_are_not_split_into_two_objects() {
        let global = |address: u64, ty: &str, size: i64, direct: bool| super::GlobalInfo {
            address,
            name: format!("dat_{address:x}"),
            declaration: format!("{ty} dat_{address:x}"),
            size,
            unknown: false,
            direct,
            aggregate: false,
            elem: false,
            integer: true,
            read_as: Vec::new(),
            space: None,
        };
        let mut result = streamed("void sample(void)", "int");
        result.globals = vec![global(0x5000, "unsigned int", 4, true), global(0x5004, "unsigned int", 4, true)];
        let adjacent = global_declarations(std::slice::from_ref(&result));
        assert_eq!(adjacent, "extern unsigned int dat_5000;\nextern unsigned int dat_5004;\n");
        result.globals = vec![global(0x5000, "unsigned long", 8, true), global(0x5004, "unsigned int", 4, true)];
        let split = global_declarations(std::slice::from_ref(&result));
        assert!(!split.contains("extern "), "{split}");
        assert!(split.contains("dat_5000 is overlapped by dat_5004"), "{split}");
        assert!(split.contains("dat_5004 is overlapped by dat_5000"), "{split}");
        result.globals = vec![global(0x5000, "long", 8, false), global(0x5004, "int", 4, true)];
        let taken = global_declarations(&[result]);
        assert!(taken.starts_with("extern long dat_5000;\n"), "{taken}");
        assert!(taken.contains("dat_5004 is overlapped by dat_5000"), "{taken}");
        assert!(!taken.contains("extern int dat_5004"), "{taken}");
    }

    #[test]
    fn overlapping_string_arrays_share_one_declared_owner() {
        let string = |name: &str, address, size| super::GlobalInfo {
            address, name: name.into(), declaration: format!("char {name}[{size}]"), size,
            unknown: false, direct: true, aggregate: false, elem: false, integer: false,
            read_as: Vec::new(),
            space: None,
        };
        let mut result = streamed("void sample(void)", "int");
        result.globals = vec![string("whole", 0x5000, 16), string("part", 0x5004, 8)];
        result.code = Some("void sample(void) { consume(whole,part); }".into());
        assert_eq!(
            global_declarations(&[result]),
            "extern char whole[16];\n#define part (*(char (*)[8])((unsigned char *)&whole + 0x4))\n",
        );
    }

    #[test]
    fn overlapping_string_aliases_keep_shadowed_names_diagnostic() {
        let string = |name: &str, address, size| super::GlobalInfo {
            address, name: name.into(), declaration: format!("char {name}[{size}]"), size,
            unknown: false, direct: true, aggregate: false, elem: false, integer: false,
            read_as: Vec::new(),
            space: None,
        };
        let mut result = streamed("void sample(void)", "int");
        result.globals = vec![string("whole", 0x5000, 16), string("part", 0x5004, 8)];
        for (prototype, code) in [
            ("void sample(char *part);", "void sample(char *part) {}"),
            ("void sample(void);", "void sample(void) {\n  char whole[16]; // local\n  consume(part);\n}"),
            ("void sample(void);", "void sample(void) {\n  consume(other->part);\n}"),
        ] {
            result.proto = Some(prototype.into());
            result.code = Some(code.into());
            let declarations = global_declarations(std::slice::from_ref(&result));
            assert!(declarations.contains("whole is overlapped by part"), "{declarations}");
            assert!(!declarations.contains("#define"), "{declarations}");
        }
    }

    #[test]
    fn overlapping_string_aliases_retain_name_evidence_after_streaming() {
        let string = |name: &str, address, size| super::GlobalInfo {
            address, name: name.into(), declaration: format!("char {name}[{size}]"), size,
            unknown: false, direct: true, aggregate: false, elem: false, integer: false,
            read_as: Vec::new(),
            space: None,
        };
        let mut result = streamed("char *sample(void)", "int");
        result.globals = vec![string("whole", 0x5000, 16), string("part", 0x5004, 8)];
        for body in [
            "char *sample(void) {\n  return part;\n}",
            "char *sample(void) {\n  char whole[16]; // local\n  return part;\n}",
        ] {
            result.code = Some(body.into());
            let records = std::slice::from_ref(&result);
            let buffered = super::build_header("sample", "", "", records).unwrap();
            let names = super::GlobalAliasNames::from_results(records);
            result.code = None;
            let streamed = super::build_header_with_names("sample", "", "", std::slice::from_ref(&result), &names).unwrap();
            assert_eq!(streamed, buffered);
            assert_eq!(streamed.contains("#define part"), !body.contains("char whole"));
            let missing = super::build_header("sample", "", "", std::slice::from_ref(&result)).unwrap();
            assert!(!missing.contains("#define part"), "{missing}");
        }
    }

    #[test]
    fn stdarg_is_included_only_for_an_export_with_a_folded_va_start() {
        let mut result = streamed("int va_start(int flag);", "int");
        result.code = Some("int va_start(int flag)\n{\n  return flag;\n}\n".into());
        let plain = super::build_header("sample", "", "", std::slice::from_ref(&result)).unwrap();
        assert!(!plain.contains("<stdarg.h>"), "{plain}");
        result.stdarg = true;
        let folded = super::build_header("sample", "#include <stdbool.h>\n", "", std::slice::from_ref(&result)).unwrap();
        assert!(folded.contains("#include <stdbool.h>\n#include <stdarg.h>\n"), "{folded}");
        // A streamed export keeps the evidence after the body is released.
        let names = super::GlobalAliasNames::from_results(std::slice::from_ref(&result));
        result.code = None;
        let streamed = super::build_header_with_names("sample", "", "", std::slice::from_ref(&result), &names).unwrap();
        assert!(streamed.contains("#include <stdarg.h>\n"), "{streamed}");
    }

    #[test]
    fn a_string_literal_naming_va_list_does_not_include_stdarg_and_a_va_start_function_compiles() {
        let mut quoted = streamed("const char *tag(void);", "int");
        quoted.code = Some("const char *tag(void)\n{\n  return \"(va_list *)\";\n}\n".into());
        let mut named = streamed("int va_start(int flag);", "int");
        named.name = "va_start".into();
        named.byte_address = 0x2000;
        named.code = Some("int va_start(int flag)\n{\n  return flag + 1;\n}\n".into());
        let results = [quoted, named];
        let header = super::build_header("sample", "#include <stdbool.h>\n", "", &results).unwrap();
        assert!(!header.contains("<stdarg.h>"), "{header}");
        let gnu = std::process::Command::new("gcc")
            .arg("--version")
            .output()
            .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains("Free Software Foundation"));
        if !gnu {
            return;
        }
        let dir = std::env::temp_dir().join(format!("kuna-stdarg-literal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("sample.c");
        let body: String = results.iter().filter_map(|r| r.code.clone()).collect();
        std::fs::write(&source, format!("{header}\n{body}")).unwrap();
        let out = std::process::Command::new("gcc").args(["-fsyntax-only", "-std=gnu17", "-w"]).arg(&source).output().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn overlapping_string_aliases_respect_header_and_call_names() {
        let string = |name: &str, address, size| super::GlobalInfo {
            address, name: name.into(), declaration: format!("char {name}[{size}]"), size,
            unknown: false, direct: true, aggregate: false, elem: false, integer: false,
            read_as: Vec::new(),
            space: None,
        };
        let mut result = streamed("void sample(void)", "int");
        result.globals = vec![string("whole", 0x5000, 16), string("part", 0x5004, 8)];
        result.code = Some("void sample(void) { consume(whole, part); }".into());
        for (prelude, types, calls) in [
            ("#define part 3\n", "", vec![]),
            ("", "typedef int whole;\n", vec![]),
            ("", "", vec!["int helper(int part);".into()]),
        ] {
            result.call_declarations = calls;
            let header = super::build_header("sample", prelude, types, std::slice::from_ref(&result)).unwrap();
            assert!(header.contains("whole is overlapped by part"), "{header}");
            assert!(!header.contains("#define part (*"), "{header}");
        }
    }

    /// `source` compiles as C11 with the `cc` flags `flags`, where a `cc` is installed.
    fn compiles_with(header: &str, flags: &[&str]) {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let mut cc = match Command::new("cc")
            .args(["-std=c11", "-fsyntax-only"])
            .args(flags)
            .args(["-x", "c", "-"])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(cc) => cc,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("skipping the compile check: no `cc`");
                return;
            }
            Err(e) => panic!("`cc` is installed but did not start: {e}"),
        };
        cc.stdin.take().unwrap().write_all(header.as_bytes()).unwrap();
        let out = cc.wait_with_output().unwrap();
        assert!(out.status.success(), "{}\n{header}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn a_width_the_prelude_lacks_is_declared_as_a_byte_array_of_that_width() {
        let prelude = "typedef unsigned char undefined1;\ntypedef unsigned long long undefined8;\n";
        let mut result = streamed("void sample(undefined10 a0);", "undefined10");
        result.globals = vec![super::GlobalInfo {
            address: 0x5000, name: "masks".into(), declaration: "undefined9 masks".into(), size: 9,
            unknown: false, direct: true, aggregate: false, elem: false, integer: false,
            read_as: Vec::new(),
            space: None,
        }];
        result.code = Some("void sample(undefined10 a0) { undefined8 v1; undefined12 v2; xundefined7 v3; }".into());
        let header = super::build_header("sample", prelude, "", std::slice::from_ref(&result)).unwrap();
        for width in [9, 10, 12] {
            let typedef = format!("typedef struct {{ unsigned char b[{width}]; }} undefined{width};\n");
            assert!(header.contains(&typedef), "{header}");
        }
        compiles(&header);
        assert!(!header.contains("} undefined8;") && !header.contains("} undefined7;"), "{header}");
        assert!(header.find("} undefined9;") < header.find("masks"), "{header}");
        result.code = None;
        let header = super::build_header("sample", prelude, "", std::slice::from_ref(&result)).unwrap();
        assert!(header.contains("} undefined10;\n"), "a streamed record keeps its parameter's width: {header}");
        let plain = streamed("void sample(int a0)", "int");
        let header = super::build_header("sample", prelude, "", std::slice::from_ref(&plain)).unwrap();
        assert!(!header.contains("widths the prelude does not define"), "{header}");
        let mut body_only = plain.clone();
        body_only.code = Some("void sample(int a0) { p = (undefined11 *)a0; }".into());
        let names = super::GlobalAliasNames::from_results(std::slice::from_ref(&body_only));
        body_only.code = None;
        let records = std::slice::from_ref(&body_only);
        let header = super::build_header_with_names("sample", prelude, "", records, &names).unwrap();
        assert!(header.contains("} undefined11;\n"), "a released body still counts: {header}");
        let typed = "typedef struct { unsigned char b[9]; } undefined9;\n";
        let header = super::build_header("sample", prelude, typed, std::slice::from_ref(&result)).unwrap();
        assert_eq!(header.matches("} undefined9;").count(), 1, "{header}");
        compiles(&header);
        let mut named = streamed("int undefined9(void);", "int");
        named.code = Some("int undefined9(void) { return 0; }".into());
        let header = super::build_header("sample", prelude, "", std::slice::from_ref(&named)).unwrap();
        assert!(!header.contains("} undefined9;"), "a function named undefined9 is no use of the type: {header}");
        compiles(&header);
    }

    /// A real use of `undefined9` and a function of that name cannot both be
    /// declared. The type stays, as for `stat`, and the prototype is omitted
    /// and reported.
    #[test]
    fn a_function_named_like_a_used_width_gives_way_to_the_type() {
        let mut named = streamed("int undefined9(undefined9 a0);", "undefined9");
        named.emitted_c_name = Some("undefined9".into());
        let header = super::build_header("sample", "", "", std::slice::from_ref(&named)).unwrap();
        assert!(header.contains("} undefined9;"), "{header}");
        assert!(header.contains("`sub_1000` is a type name above; prototype omitted"), "{header}");
        assert!(header.contains("conflicts with a data or type declaration"), "{header}");
    }

    /// A width only the variable list names (a stack object the C does not
    /// declare) is no use of the type: it gets no typedef, and a global of
    /// that name is declared, not refused.
    #[test]
    fn a_width_only_the_variable_list_names_is_not_declared() {
        let mut result = streamed("void sample(int a0);", "int");
        result.variables[0].type_name = "undefined20".into();
        result.variables[0].name = "local_1c".into();
        result.code = Some("void sample(int a0) { consume(a0); }".into());
        let header = super::build_header("sample", "", "", std::slice::from_ref(&result)).unwrap();
        assert!(!header.contains("undefined20"), "{header}");
        result.globals = vec![width_global(0x5000, "undefined20", "int undefined20", true)];
        let header = super::build_header("sample", "", "", std::slice::from_ref(&result)).unwrap();
        assert!(header.contains("extern int undefined20;") && !header.contains("} undefined20;"), "{header}");
        compiles(&header);
    }

    /// An enumerator named like a width, or an omitted global's name in a
    /// comment, is no use of the type, and an enumerator keeps its name.
    #[test]
    fn an_enumerator_or_an_omitted_global_does_not_make_a_width() {
        let types = "typedef enum state {\n  idle = 0,\n  undefined9 = 1\n} state;\n";
        let mut result = streamed("void sample(state a0);", "state");
        let header = super::build_header("sample", "", types, std::slice::from_ref(&result)).unwrap();
        assert!(!header.contains("} undefined9;"), "{header}");
        compiles(&header);
        let global = |address| super::GlobalInfo {
            address, name: "undefined9".into(), declaration: "int undefined9".into(), size: 4,
            unknown: false, direct: true, aggregate: false, elem: false, integer: true,
            read_as: Vec::new(),
            space: None,
        };
        result.globals = vec![global(0x5000), global(0x6000)];
        let header = super::build_header("sample", "", types, std::slice::from_ref(&result)).unwrap();
        assert!(header.contains("multiple storage addresses"), "{header}");
        assert!(!header.contains("} undefined9;"), "{header}");
        compiles(&header);
    }

    /// A function or global named `undefinedN` that a body passes as a value is
    /// no use of the type: a typedef would redefine the name.
    #[test]
    fn a_value_named_like_a_width_is_no_use_of_the_type() {
        let global = |address, name: &str, declaration: &str, size| super::GlobalInfo {
            address, name: name.into(), declaration: declaration.into(), size,
            unknown: false, direct: true, aggregate: false, elem: false, integer: true,
            read_as: Vec::new(),
            space: None,
        };
        let mut user = streamed("void use(void);", "int");
        user.code = Some("void use(void) { consume(undefined9); if (undefined9 != 0) {} }".into());
        user.globals = vec![global(0x5000, "undefined9", "int undefined9", 4)];
        let header = super::build_header("sample", "", "", std::slice::from_ref(&user)).unwrap();
        assert!(!header.contains("} undefined9;") && header.contains("extern int undefined9;"), "{header}");
        compiles(&header);

        let mut function = streamed("int undefined9(void);", "int");
        function.name = "undefined9".into();
        let mut taker = streamed("void reg(void);", "int");
        taker.name = "reg".into();
        taker.code = Some("void reg(void) { atexit2(undefined9); }".into());
        let header = super::build_header("sample", "", "", &[function, taker]).unwrap();
        assert!(!header.contains("} undefined9;") && header.contains("int undefined9(void);"), "{header}");
        assert!(!header.contains("prototype omitted"), "{header}");
        compiles(&header);
    }

    /// Two omitted globals of one name, and a global declared `undefined9
    /// masks`: the omitted ones declare nothing, so the type is still defined.
    #[test]
    fn omitted_globals_named_like_a_width_leave_the_type_defined() {
        let global = |address, name: &str, declaration: &str| super::GlobalInfo {
            address, name: name.into(), declaration: declaration.into(), size: 9,
            unknown: false, direct: true, aggregate: false, elem: false, integer: false,
            read_as: Vec::new(),
            space: None,
        };
        let mut result = streamed("void sample(void);", "int");
        result.globals = vec![
            global(0x5000, "undefined9", "int undefined9"),
            global(0x6000, "undefined9", "int undefined9"),
            global(0x7000, "masks", "undefined9 masks"),
        ];
        let header = super::build_header("sample", "", "", std::slice::from_ref(&result)).unwrap();
        assert!(header.contains("multiple storage addresses"), "{header}");
        assert!(header.contains("} undefined9;") && header.contains("extern undefined9 masks;"), "{header}");
        compiles(&header);
    }

    fn width_global(address: u64, name: &str, declaration: &str, direct: bool) -> super::GlobalInfo {
        super::GlobalInfo {
            address, name: name.into(), declaration: declaration.into(), size: 4,
            unknown: false, direct, aggregate: false, elem: false, integer: direct,
            read_as: Vec::new(),
            space: None,
        }
    }

    /// `extern int undefined9; /* also used as: char undefined9 */` still
    /// declares `undefined9`: the comment is no part of the name, so a bare
    /// use of it is a value, as in the line without the comment.
    #[test]
    fn a_comment_after_a_global_does_not_hide_its_name() {
        let mut user = streamed("void use(void);", "int");
        user.code = Some("void use(void) { consume(undefined9); }".into());
        user.globals = vec![
            width_global(0x5000, "undefined9", "int undefined9", true),
            width_global(0x5000, "undefined9", "char undefined9", false),
        ];
        let header = super::build_header("sample", "", "", std::slice::from_ref(&user)).unwrap();
        assert!(header.contains("extern int undefined9; /* also used as: char undefined9 */"), "{header}");
        assert!(!header.contains("} undefined9;"), "{header}");
        compiles(&header);
    }

    /// A body that multiplies a global named like a width does not use the type.
    #[test]
    fn a_multiplied_global_named_like_a_width_is_no_type() {
        for code in ["consume(undefined9 * 2);", "consume(undefined9 * scale);", "{ undefined9 * scale; }"] {
            let mut user = streamed("void use(void);", "int");
            user.code = Some(format!("void use(void) {{ {code} }}"));
            user.globals = vec![width_global(0x5000, "undefined9", "int undefined9", true)];
            let header = super::build_header("sample", "", "", std::slice::from_ref(&user)).unwrap();
            assert!(!header.contains("} undefined9;") && header.contains("extern int undefined9;"), "{code}: {header}");
            compiles(&header);
        }
    }

    /// A type use and a separately emitted global of one name cannot be
    /// declared together and the global cannot be renamed here: the export
    /// refuses, buffered or streamed, naming the width.
    #[test]
    fn a_width_and_a_global_of_one_name_refuse_the_export() {
        let mut result = streamed("void sample(void);", "int");
        result.globals = vec![
            width_global(0x5000, "undefined9", "int undefined9", true),
            width_global(0x6000, "masks", "undefined9 masks", true),
        ];
        let records = std::slice::from_ref(&result);
        let error = super::build_header("sample", "", "", records).unwrap_err();
        assert!(error.contains("`undefined9`") && error.contains("global object"), "{error}");
        result.code = Some("void sample(void) { consume(masks); }".into());
        let names = super::GlobalAliasNames::from_results(std::slice::from_ref(&result));
        result.code = None;
        let error = super::build_header_with_names("sample", "", "", std::slice::from_ref(&result), &names).unwrap_err();
        assert!(error.contains("`undefined9`"), "{error}");
        result.globals.remove(0);
        let header = super::build_header("sample", "", "", std::slice::from_ref(&result)).unwrap();
        assert!(header.contains("} undefined9;"), "{header}");
        compiles(&header);
    }

    /// Call declarations that disagree emit only a comment, which declares
    /// nothing, so a bare use of that name still gets the width.
    #[test]
    fn disagreeing_call_declarations_do_not_hold_the_width_name() {
        let mut caller = streamed("void use(void);", "int");
        caller.code = Some("void use(void) { consume(undefined9); }".into());
        caller.call_declarations = vec!["int undefined9(int);".into(), "long undefined9(long);".into()];
        let header = super::build_header("sample", "", "", std::slice::from_ref(&caller)).unwrap();
        assert!(header.contains("} undefined9;"), "{header}");
        caller.call_declarations = vec!["int undefined9(int);".into()];
        let header = super::build_header("sample", "", "", std::slice::from_ref(&caller)).unwrap();
        assert!(!header.contains("} undefined9;") && header.contains("extern int undefined9(int);"), "{header}");
        compiles(&header);
    }

    /// A parameter named after a non-ASCII type and spelled like a width is
    /// no panic on either header path, and no width.
    #[test]
    fn a_non_ascii_identifier_before_a_width_name_builds_the_header() {
        let types = "typedef int café_t;\n";
        assert!(super::typedef_names(types).contains("café_t"));
        let mut result = streamed("void sample(café_t undefined9);", "café_t");
        result.code = Some("void sample(café_t undefined9) { puts(\"é undefined9\"); }".into());
        let buffered = super::build_header("sample", "", types, std::slice::from_ref(&result)).unwrap();
        let names = super::GlobalAliasNames::from_results(std::slice::from_ref(&result));
        result.code = None;
        let streamed = super::build_header_with_names("sample", "", types, std::slice::from_ref(&result), &names).unwrap();
        assert_eq!(streamed, buffered);
        assert!(buffered.contains("void sample(café_t undefined9);") && !buffered.contains("} undefined9;"), "{buffered}");
    }

    /// A typedef whose enum body holds a member spelled like an attribute is
    /// still read, and so is one with a real trailing attribute.
    #[test]
    fn a_typedef_name_survives_attribute_like_text_in_a_member() {
        let types = "typedef enum undefined9 {\n  marker__attribute__suffix = 0\n} undefined9;\n\
                     typedef struct { char a; } packed_t __attribute__((packed));\n";
        let got = super::typedef_names(types);
        assert!(got.contains("undefined9") && got.contains("packed_t"), "{got:?}");
        let result = streamed("void sample(undefined9 a0);", "undefined9");
        let header = super::build_header("sample", "", types, std::slice::from_ref(&result)).unwrap();
        assert_eq!(header.matches("} undefined9;").count(), 1, "{header}");
        compiles(&header);
    }

    /// `header` compiles on its own as C11, where a `cc` is installed.
    fn compiles(header: &str) {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let mut cc = match Command::new("cc")
            .args(["-std=c11", "-fsyntax-only", "-x", "c", "-"])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(cc) => cc,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("skipping the compile check: no `cc`");
                return;
            }
            Err(e) => panic!("`cc` is installed but did not start: {e}"),
        };
        cc.stdin.take().unwrap().write_all(header.as_bytes()).unwrap();
        let out = cc.wait_with_output().unwrap();
        assert!(out.status.success(), "{}\n{header}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn complete_project_checks_actual_c_names_after_bodies_are_streamed() {
        let conflicts = |types: &str, records: &[FuncResult]| {
            crate::kuna_projectfunctionnames::conflicts(records, &super::typedef_names(types)).len()
        };
        let mut first = streamed("void linked(void)", "int");
        first.name = "source_one".into();
        first.emitted_c_name = Some("linked".into());
        first.byte_address = 0x1000;
        let mut second = first.clone();
        second.name = "source_two".into();
        second.byte_address = 0x2000;
        assert_eq!(conflicts("", &[first.clone(), first.clone()]), 0);
        let records = [first.clone(), second];
        assert_eq!(conflicts("", &records), 1);
        let header = super::build_header("fresh.so", "", "", &records).unwrap();
        assert!(header.contains("/* C function name has multiple owning entries, including 0x1000 */"), "{header}");
        assert!(!header.contains("#error"), "{header}");
        assert_eq!(conflicts("typedef int linked;", &[first.clone()]), 1);
        first.globals.push(super::GlobalInfo {
            address: 0x5000, name: "linked".into(), declaration: "int linked".into(),
            size: 4, unknown: false, direct: false, aggregate: false, elem: false, integer: false,
            read_as: Vec::new(),
            space: None,
        });
        assert_eq!(conflicts("", &[first]), 1);
    }

    #[test]
    fn streamed_call_declarations_keep_types_and_avoid_repeating_definitions() {
        let mut result = streamed("int local(int a0);", "int");
        result.call_declarations = vec![
            "int local(int);".into(),
            "int external_value(struct_42 *value);".into(),
            "int external_value(struct_42 *value);".into(),
            "int split(int);".into(),
            "long split(long);".into(),
        ];
        assert!(super::names_any_type(&result, &["struct_42".into()]));
        let header = super::build_header("fresh", "", "", &[result]).unwrap();
        assert_eq!(header.matches("extern int external_value").count(), 1);
        assert!(!header.contains("extern int local"));
        assert!(!header.contains("extern int split") && !header.contains("extern long split"), "{header}");
    }

    #[test]
    fn a_data_import_read_at_two_types_is_left_undeclared_as_a_global_is() {
        let reader = |proto: &str, address: u64, declarations: &[&str]| {
            let mut result = streamed(proto, "int");
            result.name = format!("sub_{address:x}");
            result.address = address;
            result.byte_address = address;
            result.call_declarations = declarations.iter().map(|d| (*d).into()).collect();
            result
        };
        let results = [
            reader("int first(int a0);", 0x1000, &["unsigned long stderr;", "long feed;", "int feed(int);"]),
            reader("int second(int a0);", 0x2000, &["unsigned long stderr;"]),
            reader("int third(int a0);", 0x3000, &["FILE *stderr;", "int optind;"]),
            reader("int fourth(int a0);", 0x4000, &["unsigned int optind;"]),
            reader("int fifth(int a0);", 0x5000, &["unsigned int optind;"]),
            reader("int sixth(int a0);", 0x6000, &["unsigned int stdin;", "FILE *stdin;"]),
            reader(
                "int seventh(int a0);",
                0x7000,
                &["char **environ;", "extern int environ(KUNA_ANY_ARGS);", "extern long opterr(KUNA_ANY_ARGS);"],
            ),
        ];
        let header = super::build_header("fresh", "", "", &results).unwrap();
        assert!(!header.contains("extern unsigned long stderr;") && !header.contains("extern FILE *stderr;"), "{header}");
        assert!(header.contains("/* Call target declarations disagree: FILE *stderr; unsigned long stderr; */"), "{header}");
        assert!(!header.contains("extern long feed") && !header.contains("extern int feed"), "{header}");
        assert!(!header.contains("extern unsigned int optind;") && !header.contains("extern int optind;"), "{header}");
        assert!(header.contains("/* Call target declarations disagree: int optind; unsigned int optind; */"), "{header}");
        assert!(header.contains("/* Call target declarations disagree: FILE *stdin; unsigned int stdin; */"), "{header}");
        assert!(!header.contains("extern char **environ;") && !header.contains("extern int environ(KUNA_ANY_ARGS);"), "{header}");
        assert!(header.contains("/* Call target declarations disagree: char **environ; int environ(KUNA_ANY_ARGS); */"), "{header}");
        assert!(header.contains("extern long opterr(KUNA_ANY_ARGS);"), "{header}");
    }

    /// The declarations one function's two sized address-only pointees give (`int
    /// imported_pair;` and `long imported_pair;`, as the printer's collector
    /// emits them) are a disagreement: a comment, and no `extern`.
    #[test]
    fn two_address_only_pointees_in_one_function_are_left_undeclared() {
        let mut result = streamed("int both(void);", "int");
        result.call_declarations = vec!["int imported_pair;".into(), "long imported_pair;".into()];
        let header = super::build_header("fresh", "", "", &[result]).unwrap();
        assert!(header.contains("/* Call target declarations disagree: int imported_pair; long imported_pair; */"), "{header}");
        assert!(!header.lines().any(|line| line.starts_with("extern") && line.contains("imported_pair")), "{header}");
    }

    /// A struct tag spelled like a function is no object: `struct feed *feed(void);`
    /// declares a function, so the import fallback `extern int feed(KUNA_ANY_ARGS);`
    /// does not turn it into a disagreement, and a caller compiles against the
    /// typed prototype.
    #[test]
    fn a_struct_tag_named_like_a_function_does_not_make_it_an_object() {
        for (declaration, name, object) in [
            ("struct feed *feed(void);", "feed", false),
            ("union feed feed(void);", "feed", false),
            ("enum feed feed(int);", "feed", false),
            ("struct feed feed;", "feed", true),
            ("struct feed *feed;", "feed", true),
            ("struct feed *feed;", "other", false),
            ("int (*feed)(void);", "feed", true),
            ("int feed[4];", "feed", true),
            ("char **environ;", "environ", true),
            ("int (*feed(int))(void);", "feed", false),
        ] {
            assert_eq!(super::declares_object(declaration, name), object, "{declaration} / {name}");
        }
        let mut result = streamed("int caller(void);", "int");
        result.call_declarations = vec!["struct feed *feed(void);".into(), "extern int feed(KUNA_ANY_ARGS);".into()];
        let prelude = "#define KUNA_ANY_ARGS\n";
        let header = super::build_header("fresh", prelude, "", &[result]).unwrap();
        assert!(header.lines().any(|line| line == "extern struct feed *feed(void);"), "{header}");
        assert!(!header.contains("Call target declarations disagree"), "{header}");
        let unit = format!("{header}\nstruct feed *use(void) {{ return feed(); }}\n");
        compiles_with(&unit, &["-Werror=implicit-function-declaration", "-DKUNA_DECLARE_HELPERS"]);
    }

    #[test]
    fn helper_declarations_stay_out_of_the_call_targets_until_asked_for() {
        let mut result = streamed("int local(int a0);", "int");
        result.call_declarations = vec![
            "int puts(char *a0);".into(),
            "bool SCARRY4(KUNA_ANY_ARGS);".into(),
            "undefined8 puts(KUNA_ANY_ARGS);".into(),
            "void local(KUNA_ANY_ARGS);".into(),
        ];
        let header = super::build_header("fresh", "", "", &[result]).unwrap();
        let at = |text: &str| header.find(text).unwrap_or_else(|| panic!("no {text}: {header}"));
        let (targets, block, prototypes) =
            (at("/* declared call targets */"), at("#ifdef KUNA_DECLARE_HELPERS"), at("/* function prototypes */"));
        assert!(targets < block && block < prototypes, "{header}");
        assert!(header[targets..block].contains("extern int puts(char *a0);"), "{header}");
        assert!(!header[targets..block].contains("SCARRY4"), "{header}");
        assert!(header[block..prototypes].contains("#ifndef SCARRY4\nextern bool SCARRY4(KUNA_ANY_ARGS);\n#endif\n"), "{header}");
        assert!(!header.contains("puts(KUNA_ANY_ARGS)") && !header.contains("local(KUNA_ANY_ARGS)"), "{header}");
    }

    #[test]
    fn an_import_declaration_is_written_unless_the_header_declares_its_name() {
        let mut result = streamed("int local(int a0);", "int");
        result.call_declarations = vec![
            "extern void __libc_start_main(KUNA_ANY_ARGS);".into(),
            "extern undefined8 local(KUNA_ANY_ARGS);".into(),
            "extern undefined8 environ(KUNA_ANY_ARGS);".into(),
            "extern undefined4 puts(KUNA_ANY_ARGS);".into(),
            "int puts(char *a0);".into(),
        ];
        result.globals.push(super::GlobalInfo {
            address: 0x5000, name: "environ".into(), declaration: "char **environ".into(),
            size: 8, unknown: false, direct: true, aggregate: false, elem: false, integer: false,
            read_as: Vec::new(),
            space: None,
        });
        let header = super::build_header("fresh", "", "", &[result]).unwrap();
        let block = "\n/* the imports the code calls with no known prototype */\n\
                     extern void __libc_start_main(KUNA_ANY_ARGS);\n";
        assert!(header.contains(block), "{header}");
        assert!(!header.contains("KUNA_DECLARE_HELPERS"), "{header}");
        for name in ["local", "environ", "puts"] {
            assert!(!header.contains(&format!("{name}(KUNA_ANY_ARGS)")), "{header}");
        }
    }

    fn wide_call() -> FuncResult {
        let mut result = streamed("unsigned long long caller(void);", "unsigned long long");
        result.call_declarations = vec!["unsigned long long producer(int,int,int,int);".into()];
        result.callwide_prototypes = vec![kuna_decomp::kuna_callwide::ExportPrototype {
            name: "producer".into(), entry: 0x2000, signed: false,
            inputs: vec![true; 4], definition: false,
        }];
        result
    }

    #[test]
    fn a_helper_named_like_a_wide_call_target_neither_declares_nor_contradicts_it() {
        let mut result = wide_call();
        result.call_declarations.push("void producer(KUNA_ANY_ARGS);".into());
        let header = super::build_header("fresh", "", "", std::slice::from_ref(&result)).unwrap();
        assert!(header.contains("extern unsigned long long producer(int,int,int,int);"), "{header}");
        assert!(!header.contains("producer(KUNA_ANY_ARGS)"), "{header}");
        result.call_declarations.retain(|declaration| declaration.contains("KUNA_ANY_ARGS"));
        assert!(super::build_header("fresh", "", "", &[result]).is_err());
    }

    #[test]
    fn wide_call_header_conflicts_refuse_instead_of_omitting_the_declaration() {
        let result = wide_call();
        let header = super::build_header("fresh", "", "", std::slice::from_ref(&result)).unwrap();
        assert!(header.contains("extern unsigned long long producer(int,int,int,int);"));
        let mut missing = result.clone();
        missing.call_declarations.clear();
        assert!(super::build_header("fresh", "", "", &[missing]).is_err());
        let mut conflicting = result.clone();
        conflicting.call_declarations.push("long long producer(int,int,int,int);".into());
        assert!(super::build_header("fresh", "", "", &[conflicting]).is_err());
        for types in ["typedef int producer;", ""] {
            let prelude = if types.is_empty() { "typedef int producer;" } else { "" };
            assert!(super::build_header("fresh", prelude, types, std::slice::from_ref(&result)).is_err());
        }
        let mut data_collision = result.clone();
        data_collision.globals.push(super::GlobalInfo {
            address: 0x5000, name: "producer".into(), declaration: "int producer".into(),
            size: 4, unknown: false, direct: false, aggregate: false, elem: false, integer: false,
            read_as: Vec::new(),
            space: None,
        });
        assert!(super::build_header("fresh", "", "", &[data_collision]).is_err());
        for change in 0..3 {
            let mut another = result.clone();
            match change {
                0 => another.callwide_prototypes[0].signed = true,
                1 => another.callwide_prototypes[0].inputs.pop().map(|_| ()).unwrap(),
                _ => another.callwide_prototypes[0].entry += 4,
            }
            assert!(super::build_header("fresh", "", "", &[result.clone(), another]).is_err());
        }
        let mut buffered = result.clone();
        buffered.code = Some("unsigned long long caller(void) { return producer(1,2,3,4); }".into());
        assert_eq!(super::build_header("fresh", "", "", &[buffered]).unwrap(), header);
    }

    #[test]
    fn selected_wide_definition_requires_the_exact_typed_contract() {
        let caller = wide_call();
        let mut definition = streamed("unsigned long long producer(int a,int b,int c,int d);", "int");
        definition.address = 0x2000;
        definition.byte_address = 0x2000;
        definition.callwide_prototypes = caller.callwide_prototypes.clone();
        definition.callwide_prototypes[0].definition = true;
        let header = super::build_header("fresh", "", "", &[caller.clone(), definition.clone()]).unwrap();
        assert!(!header.contains("extern unsigned long long producer"));
        assert!(header.contains("producer(int a,int b,int c,int d)"));
        let mut duplicate = definition.clone();
        duplicate.byte_address = 0x3000;
        duplicate.callwide_prototypes.clear();
        assert!(super::build_header("fresh", "", "", &[definition.clone(), duplicate]).is_err());
        let mut missing = definition.clone();
        missing.callwide_prototypes.clear();
        assert!(super::build_header("fresh", "", "", &[caller.clone(), missing]).is_err());
        let mut unsigned_input = definition.clone();
        unsigned_input.proto = Some("unsigned long long producer(int a,int b,int c,unsigned int d);".into());
        unsigned_input.callwide_prototypes[0].inputs[3] = false;
        let mut unsigned_caller = caller.clone();
        unsigned_caller.call_declarations = vec!["unsigned long long producer(unsigned int,int,int,int);".into()];
        unsigned_caller.callwide_prototypes[0].inputs[0] = false;
        assert!(super::build_header("fresh", "", "", &[caller.clone(), unsigned_caller.clone()]).is_err());
        let header = super::build_header("fresh", "", "", &[caller.clone(), unsigned_caller, unsigned_input]).unwrap();
        assert!(header.contains("producer(int a,int b,int c,unsigned int d)"));
        assert!(!header.contains("extern unsigned long long producer"));
        for change in 0..3 {
            let mut wrong = definition.clone();
            match change {
                0 => wrong.callwide_prototypes[0].signed = true,
                1 => wrong.callwide_prototypes[0].inputs.push(true),
                _ => wrong.callwide_prototypes[0].entry += 4,
            }
            assert!(super::build_header("fresh", "", "", &[caller.clone(), wrong]).is_err());
        }
    }

    /// A result carrying only what the streaming export keeps.
    fn streamed(proto: &str, param_type: &str) -> FuncResult {
        FuncResult {
            name: "sub_1000".into(),
            address: 0x1000,
            byte_address: 0x1000,
            size: 0x20,
            // `StreamWriter::record` nulls the body once it is appended to the
            // `.c`, long before the header is built from these records.
            code: None,
            error: None,
            proto: Some(proto.into()),
            emitted_c_name: None,
            call_declarations: Vec::new(),
            registers: Vec::new(),
            callwide_prototypes: Vec::new(),
            variables: vec![super::VarInfo {
                name: "a0".into(),
                type_name: param_type.into(),
                stack_offset: None,
                size: 8,
                is_param: true,
                arg_index: Some(0),
                line_numbers: vec![],
                addresses: vec![],
                split_piece: false,
            }],
            types: vec![],
            android_calls: None,
            stack_objects: Vec::new(),
            globals: vec![],
            viewed_records: Vec::new(),
            line_mappings: vec![],
            aliases: vec![],
            object_location: None,
            callee_hints: vec![],
            ranges: Vec::new(),
            flow: None,
            synth: None,
            pointerargs: None,
            stdarg: false,
            input_locked: None,
            warnings: Vec::new(),
            detail: None,
        }
    }

    #[test]
    fn a_register_local_has_no_asm_variable_comment() {
        let row = |name: &str, stack_offset: Option<i64>| super::VarInfo {
            name: name.into(),
            type_name: "long".into(),
            stack_offset,
            size: 8,
            is_param: false,
            arg_index: None,
            line_numbers: vec![],
            addresses: vec![],
            split_piece: false,
        };
        let mut r = streamed("long sub_1000(long);", "long");
        r.variables.extend([row("local_18", Some(-0x18)), row("v1", None)]);
        assert_eq!(
            super::var_header_lines(&r),
            "; arg:   a0 (long)\n; stack: local_18 @ [stack-0x18] (long)\n"
        );
        r.variables.retain(|v| v.kind() == "register");
        assert_eq!(super::var_header_lines(&r), "");
        assert_eq!(
            crate::project_stream::render_variables_section(&[r]),
            "\n; --- variables ---\n"
        );
    }

    #[test]
    fn pointer_arguments_use_only_the_final_successful_results() {
        use kuna_decomp::kuna_pointerargs::{Call, Parameter, Position, Record};
        let storage = (("register".into(), 0x38), 8);
        let mut callee = streamed("void sink(unsigned char *);", "unsigned char *");
        callee.code = Some("void sink(unsigned char *p) {}".into());
        callee.pointerargs = Some(Record {
            entry: ("ram".into(), 0x1000),
            parameters: vec![Some(Parameter {
                storage: storage.clone(),
                spelling: "unsigned char *".into(),
                kind: kuna_decomp::kuna_pointerargs::Kind::BytePointer,
            })],
            calls: vec![],
            names: vec![],
            fields: vec![],
        });
        let mut caller = streamed("long caller(void);", "long");
        caller.code = Some("sink(&v1);".into());
        caller.pointerargs = Some(Record {
            entry: ("ram".into(), 0x2000), parameters: vec![],
            calls: vec![Call {
                callee: ("ram".into(), 0x1000), index: 0, storage, actual: "long *".into(),
                position: Position { line: 1, column: 5 }, expression: "&v1".into(),
                site: kuna_decomp::kuna_pointerargs::Site::AddressOf,
            }],
            names: vec![],
            fields: vec![],
        });
        for failed in [false, true] {
            let mut results = vec![caller.clone(), callee.clone()];
            if failed { results[1].error = Some("timeout".into()); }
            super::reconcile_pointer_arguments(&mut results);
            let expected = if failed { "sink(&v1);" } else { "sink((unsigned char *)&v1);" };
            assert_eq!(results[0].code.as_deref(), Some(expected));
            super::reconcile_pointer_arguments(&mut results);
            assert_eq!(results[0].code.as_deref(), Some(expected));
        }
        callee.pointerargs.as_mut().unwrap().parameters[0].as_mut().unwrap().spelling = "char *".into();
        let mut results = vec![caller.clone(), callee.clone()];
        super::reconcile_pointer_arguments(&mut results);
        assert_eq!(results[0].code.as_deref(), Some("sink((char *)&v1);"));

        // A site that drifted from its text costs only that cast: the body,
        // its line mappings and the callee's declarations all stand.
        let record = caller.pointerargs.as_mut().unwrap();
        let mut drifted = record.calls[0].clone();
        drifted.position = Position { line: 2, column: 1 };
        record.calls.push(drifted);
        let mut later = record.calls[0].clone();
        later.position.line = 3;
        record.calls.push(later);
        caller.code = Some("sink(&v1);\nsink(&v1);\nsink(&v1);".into());
        caller.line_mappings = vec![kuna_decomp::decompile_drive::LineMapping { line_number: 1, addresses: vec![0x2040] }];
        // (`--tokens`) The token map follows each cast it is given.
        let token = |line: usize, col: usize, kind: TokenKind, text: &str| kuna_decomp::kuna_srcmap::CodeToken {
            line,
            col,
            len: text.len(),
            kind,
            color: SyntaxHighlight::NoColor,
            text: text.into(),
            address: Some(0x2040),
            callee: None,
            var: None,
            decl: None,
            type_text: None,
        };
        use kuna_decomp::prettyprint::{SyntaxHighlight, TokenKind};
        let line = |n: usize| {
            [(0, TokenKind::FuncName, "sink"), (4, TokenKind::Syntax, "("), (5, TokenKind::Op, "&"),
             (6, TokenKind::Variable, "v1"), (8, TokenKind::Syntax, ")"), (9, TokenKind::Syntax, ";")]
                .map(|(col, kind, text)| token(n, col, kind, text))
        };
        let tokens: Vec<_> = (1..=3).flat_map(line).collect();
        let token_globals = (0..tokens.len()).map(|i| (i % 6 == 3).then_some(0)).collect();
        caller.detail = Some(Box::new(crate::inspect::FuncDetail { tokens, token_globals, ..Default::default() }));
        let mut stale = caller.clone();
        stale.detail = Some(Box::default());
        let mut results = vec![caller, callee.clone()];
        super::reconcile_pointer_arguments(&mut results);
        let code = "sink((char *)&v1);\nsink(&v1);\nsink((char *)&v1);";
        assert_eq!(results[0].code.as_deref(), Some(code));
        assert!(results[0].error.is_none());
        assert_eq!(results[0].line_mappings.len(), 1);
        let detail = results[0].detail.as_ref().unwrap();
        assert_eq!(detail.tokens_error, None);
        kuna_decomp::kuna_srcmap::verify(&detail.tokens, code).unwrap();
        let first: Vec<_> = detail.tokens.iter().filter(|t| t.line == 1).map(|t| (t.col, t.text.as_str())).collect();
        assert_eq!(first, [(0, "sink"), (4, "("), (5, "("), (6, "char *"), (12, ")"), (13, "&"), (14, "v1"), (16, ")"), (17, ";")]);
        let cast = &detail.tokens[3];
        assert_eq!((cast.kind, cast.color, cast.type_text.as_deref()), (TokenKind::Type, SyntaxHighlight::TypeColor, Some("char *")));
        let named: Vec<_> = detail.tokens.iter().zip(&detail.token_globals).filter(|(_, g)| g.is_some()).map(|(t, _)| t.text.as_str()).collect();
        assert_eq!(named, ["v1"; 3], "each token keeps the global it names");
        assert!(results.iter().all(|r| r.pointerargs.as_ref().is_some_and(|p| p.calls.is_empty())));

        // A map that does not rebuild the edited text is withdrawn, never shipped.
        let mut results = vec![stale, callee];
        super::reconcile_pointer_arguments(&mut results);
        let detail = results[0].detail.as_ref().unwrap();
        assert!(detail.tokens.is_empty() && detail.tokens_error.is_some(), "a stale token map is withdrawn");
    }

    /// (kuna `structsynth`) The header prune must decide "referenced" without a
    /// body: the streaming writer sets `code = None` on every record before the
    /// set reaches `build_header`, so a definition the export still names has to
    /// survive on the prototype and the variable rows alone.
    #[test]
    fn a_streamed_record_keeps_the_definition_its_prototype_names() {
        let types = concat!(
            "struct struct_0 {\n    unsigned char *field_0x0;\n    int field_0x8;\n};\n",
            "\n",
            "struct struct_1 {\n    unsigned long field_0x0;\n};\n",
        );
        let kept = prune_unreferenced_synth_types(
            types,
            &[streamed("void sub_1000(struct_0 *a0);", "struct_0 *")],
        );
        assert!(kept.contains("struct struct_0 {"), "{kept}");
        assert!(!kept.contains("struct struct_1 {"), "{kept}");
        // Nothing names either one: both go.
        let none = prune_unreferenced_synth_types(
            types,
            &[streamed("void sub_1000(long a0);", "long")],
        );
        assert!(!none.contains("struct struct_0 {"), "{none}");
    }

    /// (kuna `structheadless`) Only the definition of a record that a call
    /// argument is cast from or to takes the attribute, after any it has.
    #[test]
    fn a_viewed_record_is_marked_on_its_definition() {
        let types = concat!(
            "typedef struct struct_0 struct_0;\n",
            "struct struct_0 {\n    int field_0x0;\n};\n\n",
            "struct struct_10 {\n    struct_0 *field_0x0;\n};\n\n",
            "union both {\n    int a;\n} __attribute__((packed));\n",
        );
        let mut result = streamed("void sub_1000(struct_0 *a0);", "struct_0 *");
        assert_eq!(mark_viewed_records(types.into(), std::slice::from_ref(&result)), types);
        result.viewed_records = vec!["struct_0".into(), "both".into(), "opaque".into()];
        let marked = mark_viewed_records(types.into(), &[result]);
        assert!(marked.contains("struct struct_0 {\n    int field_0x0;\n} KUNA_ALIASED;\n"), "{marked}");
        assert!(marked.contains("struct struct_10 {\n    struct_0 *field_0x0;\n};\n"), "{marked}");
        assert!(marked.contains("} __attribute__((packed)) KUNA_ALIASED;\n"), "{marked}");
        assert!(marked.find("#define KUNA_ALIASED").unwrap() < marked.find("typedef struct").unwrap(), "{marked}");
    }

    /// (kuna `structsynth`) The one-pass prune keeps and drops exactly what the
    /// pass it replaced did: that pass, kept here, asked every result about one
    /// minted name at a time and grew the kept set by re-reading every kept body
    /// each round. Generated documents mix whole and partial identifiers, names
    /// a body or only a typedef line spells, defined-twice and empty records, a
    /// definition never closed, and non-ASCII neighbours.
    #[test]
    fn the_one_pass_prune_matches_the_name_by_name_pass() {
        fn reference(types: &str, results: &[FuncResult]) -> String {
            fn body_of<'a>(types: &'a str, name: &str) -> Option<&'a str> {
                let head = format!("struct {name} {{\n");
                let at = types.find(&head)? + head.len();
                let end = types[at..].find("\n};")?;
                Some(&types[at..at + end])
            }
            let minted: Vec<String> = super::synth_type_names(types);
            if minted.is_empty() {
                return types.to_string();
            }
            let mut keep: Vec<String> = minted
                .iter()
                .filter(|n| results.iter().any(|r| super::names_any_type(r, std::slice::from_ref(*n))))
                .cloned()
                .collect();
            loop {
                let grown: Vec<String> = minted
                    .iter()
                    .filter(|n| !keep.contains(n))
                    .filter(|n| keep.iter().any(|k| body_of(types, k).is_some_and(|b| contains_identifier(b, n))))
                    .cloned()
                    .collect();
                if grown.is_empty() {
                    break;
                }
                keep.extend(grown);
            }
            if keep.len() == minted.len() {
                return types.to_string();
            }
            let dropped: Vec<&String> = minted.iter().filter(|n| !keep.contains(n)).collect();
            let mut out = String::new();
            let (mut skipping, mut just_dropped) = (false, false);
            for line in types.lines() {
                if skipping {
                    skipping = line.trim() != "};";
                    just_dropped = !skipping;
                    continue;
                }
                if std::mem::take(&mut just_dropped) && line.trim().is_empty() {
                    continue;
                }
                let named = |n: &str| dropped.iter().any(|d| d.as_str() == n);
                if line.strip_prefix("struct ").and_then(|r| r.strip_suffix(" {")).is_some_and(named) {
                    skipping = true;
                    continue;
                }
                if line.strip_prefix("typedef struct ").and_then(|r| r.split_whitespace().next()).is_some_and(named) {
                    continue;
                }
                out.push_str(line);
                out.push('\n');
            }
            out
        }
        let mut state = 0x2175_u64;
        let mut next = |n: usize| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((state >> 33) as usize) % n
        };
        let mut changed = 0;
        let decorate = ["", "my_", "x", "é", " ", "*", "(", "_"];
        let trail = ["", "0", "x", "_", "é", " ", "*", ";", ")"];
        for case in 0..3000 {
            let names = 1 + next(12);
            let spell = |next: &mut dyn FnMut(usize) -> usize| {
                format!("{}struct_{}{}", decorate[next(decorate.len())], next(names + 2), trail[next(trail.len())])
            };
            let mut types = String::new();
            for _ in 0..1 + next(names + 3) {
                match next(9) {
                    0 => types.push_str(&format!("typedef struct struct_{} struct_{0};\n", next(names))),
                    1 => types.push_str("struct other {\n    int a;\n};\n\n"),
                    2 => types.push_str(&format!("struct struct_{} {{\n}};\n\n", next(names))),
                    3 => types.push_str(&format!("/* mystruct struct_{} {{\n */\n", next(names))),
                    _ => {
                        types.push_str(&format!("struct struct_{} {{\n", next(names)));
                        for _ in 0..next(4) {
                            types.push_str(&format!("    {} field_0x{:x};\n", spell(&mut next), next(64)));
                        }
                        types.push_str("};\n\n");
                    }
                }
            }
            if next(10) == 0 {
                types.push_str(&format!("struct struct_{} {{\n    int open;\n", next(names)));
            }
            let mut results = Vec::new();
            for _ in 0..next(4) {
                let mut r = streamed(&format!("void f({} a0);", spell(&mut next)), &spell(&mut next));
                if next(2) == 0 {
                    r.code = Some(format!("{{ {} v; }}", spell(&mut next)));
                }
                if next(3) == 0 {
                    r.call_declarations.push(format!("long g({} a0);", spell(&mut next)));
                }
                if next(4) == 0 {
                    r.types.push(super::TypeInfo { name: spell(&mut next), definition: String::new(), size: 0 });
                }
                if next(4) == 0 {
                    r.globals.push(super::GlobalInfo {
                        address: 0x4000,
                        name: "dat_4000".into(),
                        declaration: format!("{} dat_4000", spell(&mut next)),
                        size: 8,
                        unknown: false,
                        direct: true,
                        aggregate: true,
                        elem: false,
                        integer: false,
                        read_as: Vec::new(),
                        space: None,
                    });
                }
                results.push(r);
            }
            let pruned = prune_unreferenced_synth_types(&types, &results);
            assert_eq!(pruned, reference(&types, &results), "case {case}:\n{types}");
            changed += usize::from(pruned != types);
            // The convergence sweep's hashed lookup answers as the search does.
            let wanted: Vec<String> = (0..next(4))
                .map(|_| match next(6) {
                    0 => format!("struct_{} *", next(names)),
                    1 => format!("é struct_{}", next(names)),
                    _ => format!("struct_{}", next(names + 2)),
                })
                .collect();
            let hashed = super::TypeNames::new(&wanted);
            for r in &results {
                assert_eq!(hashed.named_by(r), super::names_any_type(r, &wanted), "case {case}: {wanted:?}");
            }
        }
        // The cases both keep everything and drop something.
        assert!((500..2500).contains(&changed), "{changed} of 3000 cases pruned");
    }

    /// (kuna `structsynth`) Under `--mode fast` the sweep's redo can run out of
    /// the watchdog budget the first pass fit in; the body that succeeded stays.
    #[test]
    fn a_failed_redo_never_replaces_a_body_that_succeeded() {
        let good = streamed("void sub_1000(struct_0 *a0);", "struct_0 *");
        let mut failed = streamed("void sub_1000(struct_1 *a0);", "struct_1 *");
        failed.error = Some("timed out".into());
        assert!(!redo_replaces(&good, &failed));
        assert!(redo_replaces(&good, &good));
        assert!(redo_replaces(&failed, &good));
        assert!(redo_replaces(&failed, &failed));
    }

    /// (kuna `structsynth`) The convergence sweep decides which results to
    /// decompile again by looking for a superseded type name in their text, so
    /// `struct_1` must not answer for `struct_10` or for `my_struct_1`.
    #[test]
    fn a_type_name_is_matched_as_a_whole_identifier() {
        assert!(contains_identifier("void f(struct_1 *a0)", "struct_1"));
        assert!(contains_identifier("  struct_1 field;", "struct_1"));
        assert!(!contains_identifier("void f(struct_10 *a0)", "struct_1"));
        assert!(!contains_identifier("void f(my_struct_1 *a0)", "struct_1"));
        assert!(!contains_identifier("void f(struct_1x *a0)", "struct_1"));
        assert!(contains_identifier("struct_1", "struct_1"));
        assert!(!contains_identifier("nothing here", "struct_1"));
        // The first hit is not the only one considered.
        assert!(contains_identifier("struct_10 a; struct_1 b;", "struct_1"));
    }

    /// Every typedef shape `field_decl_text` composes must yield its name, or a
    /// function sharing that spelling is declared next to it and the header
    /// stops compiling. Function-pointer and array typedefs do not end in their
    /// own name.
    #[test]
    fn typedef_names_reads_every_declarator_shape() {
        let block = concat!(
            "typedef struct stat stat;\n",
            "typedef char *mystr;\n",
            "typedef char buf[8];\n",
            "typedef int (*fnptr)(void);\n",
            "typedef void (*sighandler_t)(int); /* opaque */\n",
            "typedef int (*table[4])(char *, int);\n",
            "typedef int plain(void);\n",
            "struct notatypedef { int x; };\n",
            "typedef enum state {\n  idle = 0,\n  busy\n} state;\n",
            "typedef struct { char a; } packed_t __attribute__((packed));\n",
            "/* typedef int commented; */\n#define typedef_not int\n",
        );
        let got = super::typedef_names(block);
        let want: std::collections::BTreeSet<String> =
            ["stat", "mystr", "buf", "fnptr", "sighandler_t", "table", "plain", "state", "packed_t"]
                .iter()
                .map(|s| s.to_string())
                .collect();
        assert_eq!(got, want);
    }

    fn legacy_instruction_line(addr: u64, raw: &[u8], mnem: &str, body: &str) -> String {
        let hex = raw.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
        let line = format!("  {addr:08x}: {hex:<24}  {mnem:<10} {body}");
        format!("{}\n", line.trim_end())
    }

    #[test]
    fn assembly_scratch_formats_exactly_without_reallocating() {
        let mut scratch = AssemblyScratch::new();
        let capacities = (
            scratch.mnem.capacity(),
            scratch.body.capacity(),
            scratch.raw.capacity(),
            scratch.line.capacity(),
            scratch.db.capacity(),
        );
        let pointers = (
            scratch.mnem.as_ptr(),
            scratch.body.as_ptr(),
            scratch.raw.as_ptr(),
            scratch.line.as_ptr(),
            scratch.db.as_ptr(),
        );
        let mut out = String::new();

        scratch.mnem.push_str("PUSH");
        scratch.body.push_str("RBP");
        scratch.raw.push(0x55);
        scratch.emit_instruction(0x40071d, &mut out);

        scratch.mnem.clear();
        scratch.body.clear();
        scratch.raw.clear();
        scratch.mnem.push_str("RET");
        scratch.raw.push(0xc3);
        scratch.emit_instruction(0x40071e, &mut out);

        for (idx, byte) in [0x00, 0x0f, 0xa5, 0xff].into_iter().enumerate() {
            scratch.push_db(0x400720 + idx as u64, byte, &mut out);
        }
        scratch.flush_db(&mut out);

        assert_eq!(
            out,
            concat!(
                "  0040071d: 55                        PUSH       RBP\n",
                "  0040071e: c3                        RET\n",
                "  00400720: db 0x00, 0x0f, 0xa5, 0xff\n",
            )
        );
        assert_eq!(
            capacities,
            (
                scratch.mnem.capacity(),
                scratch.body.capacity(),
                scratch.raw.capacity(),
                scratch.line.capacity(),
                scratch.db.capacity(),
            )
        );
        assert_eq!(
            pointers,
            (
                scratch.mnem.as_ptr(),
                scratch.body.as_ptr(),
                scratch.raw.as_ptr(),
                scratch.line.as_ptr(),
                scratch.db.as_ptr(),
            )
        );
    }

    #[test]
    fn assembly_scratch_matches_legacy_format_edge_cases() {
        let cases: &[(&[u8], &str, &str)] = &[
            (&[], "", ""),
            (&[0x00, 0x01, 0x7f, 0x80, 0xfe, 0xff], "LOAD", "R0,0xff "),
            (
                &[0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99],
                "TENLETTERS",
                "",
            ),
            (&[0xab], "é", "operand"),
        ];
        let mut scratch = AssemblyScratch::new();
        for (idx, &(raw, mnem, body)) in cases.iter().enumerate() {
            scratch.raw.clear();
            scratch.raw.extend_from_slice(raw);
            scratch.mnem.clear();
            scratch.mnem.push_str(mnem);
            scratch.body.clear();
            scratch.body.push_str(body);
            let mut actual = String::new();
            let addr = 0x400700 + idx as u64;
            scratch.emit_instruction(addr, &mut actual);
            assert_eq!(actual, legacy_instruction_line(addr, raw, mnem, body));
        }
    }
}

/// The per-function variable comment block: `; arg:` lines (ABI order), then
/// `; stack:` lines with the signed frame offset the decompiled name lives at.
/// A local outside the frame has no line. Empty when the function recovered no
/// variables.
pub(crate) fn var_header_lines(r: &FuncResult) -> String {
    let mut out = String::new();
    emit_var_header(r, &mut out);
    out
}

fn emit_var_header(r: &FuncResult, out: &mut String) {
    for v in r.variables.iter().filter(|v| v.is_param) {
        out.push_str(&format!("; arg:   {} ({})\n", v.name, v.type_name));
    }
    for v in r.variables.iter().filter(|v| !v.is_param) {
        let Some(off) = v.stack_offset else { continue };
        let sign = if off < 0 { '-' } else { '+' };
        out.push_str(&format!(
            "; stack: {} @ [stack{}0x{:x}] ({})\n",
            v.name,
            sign,
            off.unsigned_abs(),
            v.type_name
        ));
    }
}

/// One data-tail label: display name, byte size if a typed symbol supplied
/// one, and whether a `dat_<hex>` token also resolves here (the alias case:
/// the named symbol stays the label, the `dat_` spelling is appended so the
/// `.c` token remains greppable — `<name>:  ; 0x<addr> = dat_<hex>`).
struct DataLabel {
    name: String,
    type_size: Option<i64>,
    dat_alias: bool,
    /// Printed when nonzero; a narrowed tail's [`crate::kuna_asmscope::TailScope::rank`].
    kept: u8,
}

/// `; --- data ---`: labels sorted by byte offset and space (named globals ∪
/// `dat_` tokens), each with a raw-byte dump (16/line + printable-ASCII column)
/// and an `?? (uninitialized/unmapped)` line for each part the image does not
/// hold (.bss, a gap between the regions of a memory map).
/// `scope`, when given, prints only the named globals it keeps and the ones at
/// a `dat_` address; the rest still bound a bare `dat_` label's size, so each
/// label it prints reads as it does in a tail that keeps them all.
/// A label is in one memory: a `dat_` token is no alias of a global at the same
/// number in another, and its bytes come from its own. A label in a memory
/// apart from the code names it (`; EXTMEM:0x200`).
pub(crate) fn emit_data_tail(
    prog: &ConsoleProgram,
    sections: &[(u64, u64, u32)],
    dat_addrs: &DatNames,
    scope: Option<&crate::kuna_asmscope::TailScope>,
    out: &mut String,
) {
    let manage = prog.arch().manage();
    let data_space = manage.get_default_data_space();
    let code_space_index = manage.get_default_code_space().map(|space| space.get_index());
    let shown = |space: &std::rc::Rc<kuna_base::space::AddrSpace>, byte: u64| {
        prog.output_address_offset(&Address::new(space.clone(), byte))
    };
    let tokens: BTreeMap<(u64, i32), String> = dat_addrs
        .iter()
        .filter_map(|named| {
            let (space, byte) = named.resolve(manage)?;
            let qualifier = named.space.as_ref().map(|name| format!("{name}_")).unwrap_or_default();
            Some(((byte, space.get_index()), format!("dat_{qualifier}{}", kuna_dataspace::spell(space, byte))))
        })
        .collect();
    let mut data: BTreeMap<(u64, i32), DataLabel> = BTreeMap::new();
    for (name, address, type_size) in prog.global_data_symbol_addresses() {
        let byte_vma = address.get_offset();
        let Some(space) = address.get_space() else { continue };
        let key = (byte_vma, space.get_index());
        // The processor spec names every CSR or port; without a dump of that
        // memory the tail has nothing to show for one.
        let default = [code_space_index, data_space.map(|s| s.get_index())].contains(&Some(key.1));
        if !default && !tokens.contains_key(&key) && !prog.maps_space(space) {
            continue;
        }
        let kept = match scope {
            Some(scope) if !tokens.contains_key(&key) => {
                // An operand's number says nothing of a third memory.
                let rank =
                    scope.rank(&name, byte_vma, type_size.max(1) as u64, prog.output_unit_bytes(space));
                if default || rank == 2 { rank } else { 0 }
            }
            _ => 2,
        };
        // First named symbol at an address wins (global_data_symbols
        // is address/name-sorted; duplicates at one address are aliases), unless
        // a narrowed tail keeps a later alias more firmly.
        let label = DataLabel { name, type_size: Some(type_size), dat_alias: false, kept };
        match data.entry(key) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(label);
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                if kept > slot.get().kept {
                    slot.insert(label);
                }
            }
        }
    }
    for (&key, name) in &tokens {
        data.entry(key)
            .and_modify(|l| {
                l.dat_alias = true;
                l.kept = 2;
            })
            .or_insert_with(|| DataLabel {
                name: name.clone(),
                type_size: None,
                dat_alias: false,
                kept: 2,
            });
    }
    // A name a caller stated where no symbol is, which `dat_addrs` cannot show.
    // One a narrowed tail leaves out still ends the data before it.
    for (&vma, stated) in &prog.arch().stated_data_names {
        let Some(space) = data_space else { break };
        data.entry((vma, space.get_index())).or_insert_with(|| DataLabel {
            name: stated.name.clone(),
            type_size: None,
            dat_alias: false,
            kept: scope.map_or(2, |scope| scope.rank(&stated.name, vma, 1, prog.output_unit_bytes(space))),
        });
    }
    if !data.values().any(|label| label.kept > 0) {
        return;
    }

    out.push_str("\n; --- data ---\n");
    for (&(byte_vma, space_index), label) in data.iter().filter(|(_, label)| label.kept > 0) {
        let Some(space) = manage.get_space(space_index) else { continue };
        // Size: a typed symbol's datatype size; a bare `dat_` gets
        // min(gap to the next label / containing-section end, 32), floor 1.
        // Only labels of its own space bound it, and sections lie in the code space.
        let size = match label.type_size {
            Some(s) if s > 0 => s as u64,
            _ => {
                let next_label = data
                    .range(
                        (byte_vma.saturating_add(1), i32::MIN)
                            ..=(byte_vma.saturating_add(DAT_SIZE_CAP), i32::MAX),
                    )
                    .find(|((_, space), _)| *space == space_index)
                    .map(|(&(addr, _), _)| addr);
                let sec_end = sections
                    .iter()
                    .filter(|_| code_space_index == Some(space_index))
                    .find(|&&(sv, ss, _)| byte_vma >= sv && byte_vma < sv.saturating_add(ss))
                    .map(|&(sv, ss, _)| sv.saturating_add(ss));
                let bound = [next_label, sec_end]
                    .into_iter()
                    .flatten()
                    .filter(|&b| b > byte_vma)
                    .map(|b| b - byte_vma)
                    .min()
                    .unwrap_or(DAT_SIZE_CAP);
                bound.clamp(1, DAT_SIZE_CAP)
            }
        };
        let display_vma = shown(space, byte_vma);
        let place = match kuna_dataspace::is_separate(manage, space) {
            true => format!("{}:0x{display_vma:x}", space.get_name()),
            false => format!("0x{display_vma:x}"),
        };
        let _ = match tokens.get(&(byte_vma, space_index)).filter(|_| label.dat_alias) {
            Some(token) => writeln!(out, "\n{}:  ; {place} = {}", label.name, token),
            None => writeln!(out, "\n{}:  ; {place}", label.name),
        };
        for run in prog.byte_runs(&Address::new(space.clone(), byte_vma), size as usize, false) {
            let start = byte_vma + run.start as u64;
            let Some(bytes) = run.bytes else {
                out.push_str(&format!(
                    "  {:08x}: ?? (uninitialized/unmapped, {} bytes)\n",
                    shown(space, start),
                    run.size
                ));
                continue;
            };
            for (row, chunk) in bytes.chunks(16).enumerate() {
                let hex = chunk.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
                let ascii: String =
                    chunk.iter().map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '.' }).collect();
                let display_offset = shown(space, start + row as u64 * 16);
                out.push_str(&format!("  {display_offset:08x}: {hex:<47}  |{ascii}|\n"));
            }
        }
    }
}

// --- README.md ---------------------------------------------------------------

/// One row of the README's section table.
#[derive(Debug, Clone)]
pub struct ReadmeSectionRow {
    pub name: String,
    /// In the address units the rest of the export prints.
    pub vma: u64,
    /// In bytes, whatever the target's address unit.
    pub size: u64,
    pub kind: String,
}

/// Everything the README says about the binary, as plain owned data.
///
/// Snapshotted from the `ConsoleProgram` on the thread that owns it
/// ([`Self::snapshot`]), so a streamed export can keep rewriting its README from
/// a writer thread that never sees the program.
#[derive(Debug, Clone, Default)]
pub struct ReadmeFacts {
    /// The path string printed in the `| Path |` row (the CLI passes the
    /// canonicalized on-disk path; the wasm front-end a virtual name).
    pub path_label: String,
    /// The base name the artifacts are named after.
    pub file_name: String,
    /// `None` when the file could not be stat'd, which prints as `?`.
    pub file_size: Option<u64>,
    /// The loader's description line.  `None` before the program is loaded, and
    /// every program-derived row then prints `pending`.
    pub description: Option<String>,
    /// The entry in code units, resolved through the inventory so an ARM entry
    /// carrying the Thumb mode bit prints at the even address the rest of the
    /// export uses, and in the same address units.
    pub entry: Option<u64>,
    pub sections: Vec<ReadmeSectionRow>,
    /// (kuna #1978) A narrowed export (`--functions`/`--addr`), whose `.asm`
    /// sweeps the selected functions' code instead of every code section.
    pub selection: bool,
    /// (kuna, issue #1971) `--layout per-function`: the C is one file per
    /// function under `funcs/`, indexed by `index.jsonl`, instead of one `.c`.
    pub per_function: bool,
    /// (kuna) `<name>.c` defines data with its initial values ([`build_data`]).
    pub data: bool,
}

impl ReadmeFacts {
    /// The facts known before the program is loaded: the path and its size.
    pub fn pending(binary_path: &Path, path_label: &str, file_name: &str) -> Self {
        Self {
            path_label: path_label.to_string(),
            file_name: file_name.to_string(),
            file_size: std::fs::metadata(binary_path).map(|m| m.len()).ok(),
            description: None,
            entry: None,
            sections: Vec::new(),
            selection: false,
            per_function: false,
            data: false,
        }
    }

    /// The facts a loaded program carries: [`Self::pending`] plus the
    /// architecture, entry point and section table.
    pub fn snapshot(
        binary_path: &Path,
        path_label: &str,
        file_name: &str,
        prog: &ConsoleProgram,
    ) -> Self {
        let metadata = prog.image_metadata();
        Self {
            description: Some(prog.description().to_string()),
            entry: metadata
                .and_then(|value| value.entry)
                .map(|vma| prog.find_entry_at(vma).map_or(vma, |entry| entry.addr.get_offset()))
                .map(|vma| prog.output_code_offset(vma)),
            sections: metadata
                .map(|value| {
                    value
                        .sections
                        .iter()
                        .map(|section| ReadmeSectionRow {
                            name: section.name.clone(),
                            vma: prog.output_code_offset(section.vma),
                            size: section.size,
                            kind: section.kind.to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            ..Self::pending(binary_path, path_label, file_name)
        }
    }
}

/// The README's function tally.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReadmeCounts {
    pub total: usize,
    pub ok: usize,
    pub failed: usize,
}

impl ReadmeCounts {
    pub fn of(results: &[FuncResult]) -> Self {
        let ok = results.iter().filter(|r| r.error.is_none()).count();
        Self { total: results.len(), ok, failed: results.len() - ok }
    }
}

/// Which export the README describes: the artifacts differ, so the file
/// inventory does too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadmeLayout {
    /// A whole-binary export written in one go.
    Standard,
    /// A `--stream` export: decompile-ordered `.c`, `.asm` variable comments in
    /// their own section, plus `index.jsonl` and `.streaming`.
    Streamed,
    /// A running `--progress` export: the [`Self::Standard`]
    /// artifacts, written when it completes, behind a live `index.jsonl` feed and
    /// `.streaming`.  A completed one writes the [`Self::Standard`] README.
    Progress,
}

/// Which phase a streamed export is in — the `phase` field of `.streaming`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamPhase {
    /// Loading and analyzing the binary; nothing but the README exists yet.
    #[default]
    Loading,
    /// Functions are being decompiled and appended.
    Decompiling,
    /// Every function is in; the type block and the `.asm` tails are being written.
    Finalizing,
    /// The run gave up; `error` says why.
    Failed,
}

impl StreamPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            StreamPhase::Loading => "loading",
            StreamPhase::Decompiling => "decompiling",
            StreamPhase::Finalizing => "finalizing",
            StreamPhase::Failed => "failed",
        }
    }
}

/// How far the `.asm` sweep has got — the `asm` field of `.streaming`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AsmPhase {
    #[default]
    Pending,
    Sweeping,
    Complete,
}

impl AsmPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            AsmPhase::Pending => "pending",
            AsmPhase::Sweeping => "sweeping",
            AsmPhase::Complete => "complete",
        }
    }
}

/// A streamed export's progress, as the in-progress README and `.streaming`
/// report it.
#[derive(Debug, Clone, Default)]
pub struct StreamProgress {
    pub phase: StreamPhase,
    /// Worker processes actually in use (1 when the run is serial); the number
    /// requested until the pool that answers opens.
    pub jobs: usize,
    /// Targets selected; `None` until the load resolves them.
    pub total: Option<usize>,
    /// Results written so far, failures included.
    pub done: usize,
    /// How many of `done` are error records.
    pub failed: usize,
    pub asm: AsmPhase,
    pub error: Option<String>,
    pub elapsed_s: u64,
    /// Have the `.c` / `.h` / `.asm` / `index.jsonl` been created yet?  A run
    /// that failed before they were has no inventory to describe: the folder
    /// holds this README and the status file, and nothing else.
    pub artifacts: bool,
}

impl StreamProgress {
    fn counts(&self) -> Option<ReadmeCounts> {
        self.total.map(|total| ReadmeCounts {
            total,
            ok: self.done.saturating_sub(self.failed),
            failed: self.failed,
        })
    }
}

/// `README.md`: binary metadata (file size, arch id, entry point + sections),
/// function counts, and the artifact inventory / labeling conventions.
///
/// `path_label` is the path string printed in the `| Path |` row (the CLI
/// passes `binary_path.display()`; the wasm front-end a virtual name);
/// `binary_path` itself is read for the file size.
pub fn build_readme(
    binary_path: &Path,
    path_label: &str,
    file_name: &str,
    prog: &ConsoleProgram,
    results: &[FuncResult],
) -> String {
    let facts = ReadmeFacts::snapshot(binary_path, path_label, file_name, prog);
    render_readme(&facts, Some(ReadmeCounts::of(results)), ReadmeLayout::Standard)
}

/// Render a README from snapshotted facts.  `counts` is `None` while the target
/// set is still unknown, which prints the function tally as `pending`.
pub fn render_readme(
    facts: &ReadmeFacts,
    counts: Option<ReadmeCounts>,
    layout: ReadmeLayout,
) -> String {
    render_readme_inner(facts, counts, layout, None)
}

/// The README of an export that is still running: [`render_readme`] with a
/// banner and a streaming-status section around it.
pub fn render_readme_streaming(
    facts: &ReadmeFacts,
    progress: &StreamProgress,
    layout: ReadmeLayout,
) -> String {
    // Nothing was created, so there is nothing to inventory: a file list naming
    // a `.c` that does not exist, and a guide to reading artifacts that were
    // never written, is worse than no README at all.
    if progress.phase == StreamPhase::Failed && !progress.artifacts {
        return render_readme_stillborn(facts, progress);
    }
    // A failed export is not still streaming: the banner would contradict the
    // `| Phase | failed |` row two lines under it.
    let banner = (progress.phase != StreamPhase::Failed).then_some(
        "**This export is still streaming** — `.streaming` exists until every artifact is \
         final; files are appended / rewritten while it does.",
    );
    let mut out = render_readme_inner(facts, progress.counts(), layout, banner);
    out.push_str(&render_streaming_status(progress));
    out.push_str(&render_streaming_caveats(facts, layout));
    out
}

/// The README of an export that failed before it created anything: what the
/// binary was, what is actually in the folder, and why the run stopped.
fn render_readme_stillborn(facts: &ReadmeFacts, progress: &StreamProgress) -> String {
    let mut out = format!("# {} — kuna project export\n\n", facts.file_name);
    out.push_str(
        "**This export failed before it wrote anything.** The folder holds this file and \
         `.streaming`, which records the error; no `.c`, `.h`, `.asm` or `index.jsonl` was \
         created. Fix the cause and re-run `kuna decompile-project --stream`.\n\n",
    );
    out.push_str("## Binary\n\n");
    out.push_str("| Field | Value |\n|---|---|\n");
    out.push_str(&format!("| Path | `{}` |\n", facts.path_label));
    out.push_str(&format!(
        "| File size | {} bytes |\n",
        facts.file_size.map_or_else(|| "?".to_string(), |size| size.to_string())
    ));
    out.push_str(&render_streaming_status(progress));
    out
}

/// The README's `.streaming` bullet, for a per-function export that reports
/// while it runs.
const STREAMING_STATUS_BULLET: &str = "- `.streaming` — present only while the export is running: a JSON status file\n\
     \x20 (`schema`, `phase`, `pid`, timestamps, counts, `asm`, `error`), rewritten as\n\
     \x20 the run progresses and removed when it succeeds. A `failed` phase records\n\
     \x20 why the run stopped; a `.streaming` left behind with a dead `pid` and no\n\
     \x20 `failed` phase means the run was killed.\n";

fn render_readme_inner(
    facts: &ReadmeFacts,
    counts: Option<ReadmeCounts>,
    layout: ReadmeLayout,
    banner: Option<&str>,
) -> String {
    let file_name = &facts.file_name;
    let file_size = facts.file_size.map_or_else(|| "?".to_string(), |size| size.to_string());

    let mut out = String::new();
    out.push_str(&format!("# {file_name} — kuna project export\n\n"));
    if let Some(banner) = banner {
        out.push_str(banner);
        out.push_str("\n\n");
    }
    match layout {
        ReadmeLayout::Standard => out.push_str("Generated by `kuna decompile-project`.\n\n"),
        ReadmeLayout::Streamed => {
            out.push_str("Generated by `kuna decompile-project --stream`.\n\n")
        }
        ReadmeLayout::Progress => {
            out.push_str("Generated by `kuna decompile-project --progress`.\n\n")
        }
    }
    out.push_str("## Binary\n\n");
    out.push_str("| Field | Value |\n|---|---|\n");
    out.push_str(&format!("| Path | `{}` |\n", facts.path_label));
    out.push_str(&format!("| File size | {file_size} bytes |\n"));
    match &facts.description {
        Some(description) => out.push_str(&format!("| Architecture | `{description}` |\n")),
        None => out.push_str("| Architecture | pending |\n"),
    }
    match (&facts.description, facts.entry) {
        (None, _) => out.push_str("| Entry point | pending |\n"),
        (Some(_), Some(entry)) => out.push_str(&format!("| Entry point | `0x{entry:x}` |\n")),
        (Some(_), None) => out.push_str("| Entry point | unavailable |\n"),
    }
    match counts {
        Some(counts) => out.push_str(&format!(
            "| Functions | {} total, {} decompiled, {} failed |\n",
            counts.total, counts.ok, counts.failed
        )),
        None => out.push_str("| Functions | pending |\n"),
    }

    if !facts.sections.is_empty() {
        out.push_str("\n## Sections\n\n");
        out.push_str("| Name | Address | Size (bytes) | Kind |\n|---|---|---|---|\n");
        for section in &facts.sections {
            out.push_str(&format!(
                "| `{}` | `0x{:x}` | `0x{:x}` | {} |\n",
                section.name, section.vma, section.size, section.kind
            ));
        }
    }

    out.push_str("\n## Files\n\n");
    match layout {
        _ if facts.per_function => out.push_str(&format!(
            "- `{FUNCTION_FILES_DIR}/` — one C file per decompiled function,\n\
             \x20 `{FUNCTION_FILES_DIR}/0x<window>/0x<addr>.c`, where `<window>` is `<addr>` rounded\n\
             \x20 down to 64 KiB. Each holds the function under a `// Function: <name> @ <addr>`\n\
             \x20 header (a failure appears as a `// Function: <name> @ <addr>  (error: ...)`\n\
             \x20 comment) and includes `../../{file_name}.h`. `index.jsonl` maps each function\n\
             \x20 to its file.\n"
        )),
        ReadmeLayout::Standard | ReadmeLayout::Progress => out.push_str(&format!(
            "- `{file_name}.c` — every decompiled function, address-ordered, each under a\n\
             \x20 `// Function: <name> @ <addr>` header (failures appear as\n\
             \x20 `// Function: <name> @ <addr>  (error: ...)` comments). Includes `{file_name}.h`.\n"
        )),
        ReadmeLayout::Streamed => out.push_str(&format!(
            "- `{file_name}.c` — every decompiled function, each under a\n\
             \x20 `// Function: <name> @ <addr>` header (failures appear as\n\
             \x20 `// Function: <name> @ <addr>  (error: ...)` comments). Includes `{file_name}.h`.\n\
             \x20 The blocks are in DECOMPILE order, not address order: the entry point and the\n\
             \x20 functions it reaches first, then the rest address-ordered. Under `--jobs N`\n\
             \x20 the interleaving is worker completion order and is not reproducible run to\n\
             \x20 run; `index.jsonl` is the address-to-offset index.\n"
        )),
    }
    if facts.description.as_deref().is_some_and(|arch| arch.starts_with("Carmel:")) {
        if facts.per_function {
            out.push_str(&format!(
                "- `{file_name}.c` — written separately for shared processor state, DATA definitions or initial values.\n"
            ));
        } else {
            out.push_str("  Shared processor state, DATA definitions and notes on initial values, when present, follow the functions.\n");
        }
    } else if facts.data {
        out.push_str(&match facts.per_function {
            true => format!("- `{file_name}.c` — the data outside the code space with its initial values.\n"),
            false => "\x20 The data outside the code space follows the functions, with its initial values.\n".to_string(),
        });
    }
    out.push_str(&format!(
        "- `{file_name}.h` — recompilation aid: the generated core-typedef prelude (the\n\
         \x20 Ghidra/kuna `undefined` family included), the user-defined type definitions\n\
         \x20 recovered during decompilation, and one prototype per decompiled function\n\
         \x20 (token-identical to its `.c` definition line). Compile it for the target's\n\
         \x20 data model — the prelude names the pointer width — or a recovered aggregate\n\
         \x20 with a pointer member lays out differently here than in the binary.\n"
    ));
    let swept = if facts.selection { "the selected functions' code" } else { "every code section" };
    let when = if facts.selection {
        "The disassembly is swept once the decompile\n\
         \x20 finishes, and as in every streamed export the variable comment blocks a\n\
         \x20 non-stream export prints under"
    } else {
        "The disassembly is swept before the decompile\n\
         \x20 finishes, so the variable comment blocks a non-stream export prints under"
    };
    match layout {
        ReadmeLayout::Standard | ReadmeLayout::Progress => out.push_str(&format!(
            "- `{file_name}.asm` — labeled linear disassembly of {swept}. Function\n\
             \x20 labels match the `.c` names exactly (`main:`, `sub_<addr>:`); under each label\n\
             \x20 a comment block maps the decompiled variables to their storage\n\
             \x20 (`; arg: <name> (<type>)`, `; stack: <name> @ [stack-0x18] (<type>)`).\n\
             \x20 Undecodable bytes appear as `db` lines. The `; --- data ---` tail labels the\n\
             \x20 named globals and every `dat_<hex>` address the `.c` references, with raw\n\
             \x20 bytes (`??` for unmapped/.bss ranges).\n"
        )),
        ReadmeLayout::Streamed => out.push_str(&format!(
            "- `{file_name}.asm` — labeled linear disassembly of {swept}. Function\n\
             \x20 labels match the `.c` names exactly (`main:`, `sub_<addr>:`); undecodable\n\
             \x20 bytes appear as `db` lines. {when}\n\
             \x20 each label are appended in a `; --- variables ---` section instead\n\
             \x20 (`; arg: <name> (<type>)`, `; stack: <name> @ [stack-0x18] (<type>)`), ahead\n\
             \x20 of the `; --- data ---` tail. That tail labels the named globals and every\n\
             \x20 `dat_<hex>` address the `.c` references, with raw bytes (`??` for\n\
             \x20 unmapped/.bss ranges).\n"
        )),
    }
    if facts.selection {
        out.push_str(
            "\x20 Each `; --- code range` block is one stretch of that code: the selected\n\
             \x20 functions' extents (their `size`) joined with every instruction their\n\
             \x20 decompiles decoded, which can lie outside them. The data tail labels only\n\
             \x20 the named globals the `.c` names or that code's operands point into.\n",
        );
    }
    if facts.per_function {
        out.push_str(match layout {
            ReadmeLayout::Standard => {
                "- `index.jsonl` — one JSON object per function, address-ordered: `{\"seq\",\n\
                 \x20 \"name\", \"addr\", \"size\", \"path\", \"error\"}`. `path` is the function's file\n\
                 \x20 under `funcs/`, relative to this folder.\n"
            }
            ReadmeLayout::Streamed => {
                "- `index.jsonl` — one JSON object per function, appended after that function's\n\
                 \x20 file is written: `{\"seq\", \"name\", \"addr\", \"size\", \"path\", \"error\"}`.\n\
                 \x20 `path` is the function's file under `funcs/`, relative to this folder, so the\n\
                 \x20 line is also the proof the file is complete.\n"
            }
            ReadmeLayout::Progress => {
                "- `index.jsonl` — one JSON object per function: `{\"seq\", \"name\", \"addr\",\n\
                 \x20 \"size\", \"path\", \"error\"}`. While the export runs it is a feed, a line\n\
                 \x20 appended as each function's first decompile finishes, in completion order\n\
                 \x20 and with `path` null; when the export completes it is replaced by the\n\
                 \x20 address-ordered index whose `path` names each function's file under `funcs/`.\n"
            }
        });
    }
    if layout != ReadmeLayout::Standard && facts.per_function {
        out.push_str(STREAMING_STATUS_BULLET);
    } else if layout == ReadmeLayout::Streamed {
        out.push_str(
            "- `index.jsonl` — one JSON object per function, appended after that function's\n\
             \x20 `.c` block is written: `{\"seq\", \"name\", \"addr\", \"size\", \"c_offset\",\n\
             \x20 \"c_len\", \"error\"}`. `c_offset`/`c_len` slice the `.c` to exactly that\n\
             \x20 block, so the line is also the proof the block is complete.\n\
             - `.streaming` — present only while the export is running: a JSON status file\n\
             \x20 (`schema`, `phase`, `pid`, timestamps, counts, `asm`, `error`), rewritten as\n\
             \x20 the run progresses and removed when it succeeds. A `failed` phase records\n\
             \x20 why the run stopped; a `.streaming` left behind with a dead `pid` and no\n\
             \x20 `failed` phase means the run was killed.\n",
        );
    }
    if layout == ReadmeLayout::Progress && !facts.per_function {
        out.push_str(
            "- `index.jsonl` — one JSON object per function: `{\"seq\", \"name\", \"addr\",\n\
             \x20 \"size\", \"c_offset\", \"c_len\", \"error\"}`. While the export runs it is a\n\
             \x20 feed, a line appended as each function's first decompile finishes, in\n\
             \x20 completion order and with `c_offset`/`c_len` null; when the export completes\n\
             \x20 it is replaced by the address-ordered index whose `c_offset`/`c_len` slice\n\
             \x20 the `.c` to exactly that function's block.\n\
             - `.streaming` — present only while the export is running: a JSON status file\n\
             \x20 (`schema`, `phase`, `pid`, timestamps, counts, `asm`, `error`), rewritten as\n\
             \x20 the run progresses and removed when it succeeds. A `failed` phase records\n\
             \x20 why the run stopped; a `.streaming` left behind with a dead `pid` and no\n\
             \x20 `failed` phase means the run was killed.\n",
        );
    }
    let c_files = if facts.per_function {
        format!("its `{FUNCTION_FILES_DIR}/` file")
    } else {
        format!("`{file_name}.c`")
    };
    out.push_str(&format!(
        "- `README.md` — this file.\n\
         \n\
         ## Labeling conventions\n\n\
         - Functions without a symbol name keep the generated `sub_<addr>` /\n\
         \x20 `FUN_<addr>` name in both {c_files} and `{file_name}.asm` — the label in the\n\
         \x20 `.asm` is the anchor for the same function in the `.c`.\n\
         - Unnamed data referenced by the C appears as `dat_<hex>` (the hex is the VMA);\n\
         \x20 the same spelling labels the bytes in the `.asm` data tail. When a named\n\
         \x20 global covers that address the symbol name stays the label and the `dat_`\n\
         \x20 spelling is appended: `<name>:  ; 0x<addr> = dat_<hex>`.\n"
    ));
    out
}

fn render_streaming_status(progress: &StreamProgress) -> String {
    let mut out = String::from("\n## Streaming status\n\n| Field | Value |\n|---|---|\n");
    out.push_str(&format!("| Phase | {} |\n", progress.phase.as_str()));
    out.push_str(&format!("| Elapsed | {}s |\n", progress.elapsed_s));
    out.push_str(&format!("| Workers | {} |\n", progress.jobs));
    match progress.total {
        Some(total) => out.push_str(&format!(
            "| Functions written | {} of {total} ({} failed) |\n",
            progress.done, progress.failed
        )),
        None => out.push_str("| Functions written | pending |\n"),
    }
    out.push_str(&format!("| Disassembly | {} |\n", progress.asm.as_str()));
    if let Some(error) = &progress.error {
        out.push_str(&format!("| Error | {error} |\n"));
    }
    out
}

/// How to read artifacts that are still being written — printed only when there
/// are artifacts to read.
fn render_streaming_caveats(facts: &ReadmeFacts, layout: ReadmeLayout) -> String {
    let file_name = &facts.file_name;
    let mut out = String::new();
    if facts.per_function {
        let files = match layout {
            ReadmeLayout::Progress => format!(
                "- `{FUNCTION_FILES_DIR}/`, `{file_name}.h` and `{file_name}.asm` do not exist yet; they\n\
                 \x20 are written once, when every function is in, exactly as an export without\n\
                 \x20 `--progress` writes them.\n\
                 - `index.jsonl` is the progress feed: one line per finished function, in the\n\
                 \x20 order they finished, ignoring a last line with no newline. Its `error` is\n\
                 \x20 the first decompile's; the final index, written at the end, is authoritative.\n"
            ),
            _ => format!(
                "- Each `{FUNCTION_FILES_DIR}/` file is written whole and then announced in `index.jsonl`;\n\
                 \x20 `{file_name}.asm` is append-only and may end mid-block.\n\
                 - `{file_name}.h` and `README.md` are rewritten whole every time, so they are always\n\
                 \x20 readable — but the `.h` carries no type definitions until the export completes,\n\
                 \x20 and until then it does not compile against the function files.\n"
            ),
        };
        out.push_str("\nWhile `.streaming` exists the export is incomplete:\n\n");
        out.push_str(&files);
        return out;
    }
    if layout == ReadmeLayout::Progress {
        out.push_str(&format!(
            "\nWhile `.streaming` exists the export is incomplete:\n\n\
             - `{file_name}.c`, `{file_name}.h` and `{file_name}.asm` do not exist yet; they are\n\
             \x20 written once, when every function is in, exactly as an export without\n\
             \x20 `--progress` writes them.\n\
             - `index.jsonl` is the progress feed: one line per finished function, in the\n\
             \x20 order they finished, ignoring a last line with no newline. Its `error` is\n\
             \x20 the first decompile's; the final index, written at the end, is authoritative.\n"
        ));
        return out;
    }
    out.push_str(&format!(
        "\nWhile `.streaming` exists the export is incomplete:\n\n\
         - `{file_name}.c` and `{file_name}.asm` are append-only and may end mid-block; a\n\
         \x20 line in `index.jsonl` is what says a `.c` block is whole.\n\
         - `{file_name}.h` and `README.md` are rewritten whole every time, so they are always\n\
         \x20 readable — but the `.h` carries no type definitions until the export completes,\n\
         \x20 and until then it does not compile against the `.c`.\n\
         - Function blocks already written are never rewritten: a `.c` offset stays valid.\n"
    ));
    out
}
