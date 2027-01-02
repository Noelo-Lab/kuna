//! `kuna xrefs` — the cross-reference query.
//!
//! ```text
//!   kuna xrefs <binary> --to <name|0xaddr>   [--json] [--kind k,k..] [--mode MODE]
//!   kuna xrefs <binary> --from <name|0xaddr> [--json] [--kind k,k..] [--mode MODE]
//!              [--option N V].. [--isa auto|arm|thumb] [--slice ARCH] [--target T] [--sleighpath D]
//! ```
//!
//! `--to` answers *what references this?* — every call site, branch, and data
//! reference that lands on the target. `--from` answers *what does this
//! reference?* — the target function's callees, its tail-jump targets, and the
//! data it touches. The two directions and the per-row `kind` field mirror the
//! DecLib CLI's `xref_to` / `xref_from`, which is the contract an RE agent
//! already knows.
//!
//! This is a **query, not an engine change**: it loads the binary once through
//! the same in-process seam `decompile-all` uses
//! ([`crate::decompile_all::load_program`], i.e. `bootstrap_from_object` →
//! `commit_pending_analysis`), then reads the references straight out of the
//! p-code the SLEIGH lifter already emits for every discovered function
//! ([`kuna_analysis::listing::xrefs`]). Nothing is committed into the engine, no
//! analysis pass runs that would not otherwise, and no emitted C changes.
//!
//! `--json` emits the machine-readable document; without it, one tab-separated
//! row per reference under a `#` header line.
//!
//! The rows are instruction references. A pointer the image stores in its data
//! (an initialized function pointer, a vtable slot) is a reference too, but no
//! instruction makes it; those are the separate `pointer` rows
//! ([`kuna_analysis::loader::kuna_dataptrs`]), taken from the image's own
//! rebase/relocation metadata, never merged into the instruction rows, and
//! reported with how much of that metadata they cover (`data_refs_coverage`:
//! the source for a complete list, else `partial`, `unsupported` or `none`,
//! with `data_refs_reason` saying why).
//!
//! `coverage` says what the walk examined: whether it decoded the queried
//! address, the section that address is in, and the called code it did not
//! decode because its section is not marked as code
//! ([`kuna_analysis::listing::kuna_unflaggedcode`]). An explicit `--from` source
//! in such memory is decoded when the image says it is code (decoded code calls
//! it, or an ELF symbol declares a function there), so an empty answer about
//! code there is an answer, and one about bytes nobody decoded says so.


mod java;

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use kuna_analysis::listing::kuna_unflaggedcode::{
    declared_data, declared_function, named_at, placement, Placement, UnflaggedSection,
};
use kuna_analysis::listing::xrefs::{Xref, XrefIndex, XrefKind};
use kuna_analysis::loader::kuna_dataptrs::Coverage as PointerCoverage;
use kuna_analysis::loader::kuna_kernelcache::FilesetMap;
use kuna_console::engine::{ConsoleProgram, EntryLookupError, EntrySelector};

use crate::args::take_value as take;
use crate::decompile_all::{load_program, mode_options_for_binary, Args, DriverDefaults};
use crate::function_info::{default_function_name, function_json};
use crate::jsonfmt::{dumps_indent2, Json};

/// Which way the query runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    /// Everything that references the target.
    To,
    /// Everything the target references.
    From,
}

impl Direction {
    fn as_str(self) -> &'static str {
        match self {
            Direction::To => "to",
            Direction::From => "from",
        }
    }
}

/// The parsed command line.
struct XrefArgs {
    binary: String,
    /// The `--to` / `--from` operand: a symbol name or an address.
    spec: String,
    batch: Option<Vec<String>>,
    direction: Direction,
    json: bool,
    /// `--kind call,data`: restrict to these kinds; empty means every kind.
    kinds: Vec<XrefKind>,
    /// Report instruction rows: no `--kind`, or one naming an instruction kind.
    instructions: bool,
    /// Report the data-held `pointer` rows: no `--kind`, or one naming it.
    pointers: bool,
    java: bool,
    options: Vec<(String, String)>,
    mode: Option<String>,
    slice: Option<String>,
    target: Option<String>,
    sleighpath: Option<String>,
    isa: Option<kuna_console::engine::ArmIsa>,
}

/// A resolved query target: an address, the best name the program has for it,
/// and every address the `--to` answer is taken over (`addr` included).
struct Target {
    addr: u64,
    secondary: Option<i32>,
    name: Option<String>,
    class: BTreeSet<u64>,
    by_name: bool,
    /// The slots holding a data import's address, when `--to` names one: an
    /// import kept in several (a `.got2` word per object file) is answered for
    /// all of them.
    slots: BTreeSet<u64>,
}

/// Canonical names are stable throughout one read-only reference query.
struct EntryNames {
    entries: BTreeMap<u64, String>,
    arm: bool,
    /// The `[start, end)` of every [`UnflaggedSection`].
    unflagged: Vec<(u64, u64)>,
}
impl EntryNames {
    fn at(&self, address: u64) -> Option<(u64, &str)> {
        let address = if self.arm { address & !1 } else { address };
        self.entries.get(&address).map(|name| (address, name.as_str()))
    }

    fn in_unflagged(&self, address: u64) -> bool {
        self.unflagged.iter().any(|&(lo, hi)| address >= lo && address < hi)
    }
}

/// The operand resolved to an address, before the walk that names it.
///
/// The address is what the walk needs (it is pointed at it, `build_with_focus`);
/// the naming half runs afterwards because it reads the walk's own discovered
/// functions. `name` is a name the lookup itself established, `fallback` one to
/// use only if nothing else names the address.
struct TargetSpec {
    addr: u64,
    name: Option<String>,
    fallback: Option<String>,
}

/// What the operand resolved to before the walk ran.
///
/// A name several entries carry is deliberately NOT decided here. Which
/// addresses are one callable is a property of the decoded forwarding jumps, and
/// those are only known once the walk has run — so the candidates ride into the
/// walk as its focus and the ambiguity is settled against the alias class
/// afterwards ([`Resolution::settle`]).
enum Resolution {
    Settled(TargetSpec),
    Contested {
        name: String,
        candidates: Vec<u64>,
        error: String,
    },
}

impl Resolution {
    /// The addresses the walk must decode: the settled one, or every candidate a
    /// contested name carries — an alias class cannot be read off a veneer the
    /// walk never decoded.
    fn focus(&self) -> Vec<u64> {
        match self {
            Resolution::Settled(spec) => vec![spec.addr],
            Resolution::Contested { candidates, .. } => candidates.clone(),
        }
    }

    /// Decide a contested name against the walk's alias classes.
    ///
    /// Candidates that all sit in one class are one callable under several
    /// addresses — the import shape `--to` already answers identically at either
    /// end — so the name is not ambiguous in any sense the caller can act on, and
    /// the query proceeds at the class's code half. Candidates that do not all
    /// share a class are genuinely distinct functions and keep the error.
    fn settle(self, index: &XrefIndex) -> Result<TargetSpec, String> {
        match self {
            Resolution::Settled(spec) => Ok(spec),
            Resolution::Contested { name, candidates, error } => {
                let class =
                    candidates.first().map_or_else(Default::default, |&c| index.alias_class(c));
                if !candidates.iter().all(|c| class.contains(c)) {
                    return Err(error);
                }
                Ok(TargetSpec {
                    addr: canonical_member(index, &candidates),
                    name: Some(name),
                    fallback: None,
                })
            }
        }
    }
}

/// The address a folded alias class answers at: the forwarding veneer, which is
/// the code an agent goes on to disassemble, rather than the pointer slot it
/// jumps through. Lowest address otherwise, so several veneers through one slot
/// still pick deterministically.
fn canonical_member(index: &XrefIndex, candidates: &[u64]) -> u64 {
    let mut sorted = candidates.to_vec();
    sorted.sort_unstable();
    sorted.iter().copied().find(|c| index.veneer_slot(*c).is_some()).unwrap_or(sorted[0])
}

/// `kuna xrefs` entry point.
pub fn run(argv: &[String]) -> i32 {
    let args = match parse_args(argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            usage();
            return 2;
        }
    };
    match query(&args) {
        Ok(status) => status,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// The mode a query without `--mode` loads under; [`query`] says why it is not `auto`.
pub(crate) const DEFAULT_MODE: &str = "reliable";

/// Load, index, resolve, and render — the whole command in one pass.
fn query(args: &XrefArgs) -> Result<i32, String> {
    // A reference query is not a decompile, so `--mode` is NOT resolved through
    // `auto` here: `auto` picks `aggressive` under 500 KiB, and `aggressive` is a
    // preset for the QUALITY of emitted C. Two of the passes it turns on cost a
    // whole extra decode of the program apiece and answer nothing this command
    // reads — the analysis-tier Listing walk (which `xrefs` re-walks itself) and
    // `operand_refs` (whose scalar markup `xrefs` recomputes from the p-code it
    // already has). On a 466 KB obfuscated i386 image they were 1.08 s and 0.58 s
    // of a 3.2 s answer that is byte-identical without them. `--mode aggressive`
    // still asks for the full bundle explicitly.
    let mode = Some(args.mode.as_deref().unwrap_or(DEFAULT_MODE));
    let options = mode_options_for_binary(mode, &args.binary, args.options.clone())?;
    // The query driver bundle: `xrefs` enumerates entries and walks them itself,
    // so it takes no Listing-tier injection at all — the discovery seeds the
    // injection existed to produce go straight into the reference walk below.
    let load = Args {
        binary: args.binary.clone(),
        json: args.json,
        names: None,
        addrs: Vec::new(),
        no_vars: true,
        max_fn_seconds: 0,
        options,
        func_decls: Vec::new(),
        assertions: Vec::new(),
        assert_strict: false,
        slice: args.slice.clone(),
        target: args.target.clone(),
        sleighpath: args.sleighpath.clone(),
        isa: args.isa,
        raw_image: false,
        base: None,
        ..Args::serial()
    };
    // The object view first: an input without one (a UEFI TE) is refused
    // before the engine is brought up for nothing. A missing file keeps the
    // message `load_program` would have given it.
    std::fs::canonicalize(&args.binary)
        .map_err(|_| format!("binary not found: {}", args.binary))?;
    let (bytes, fileset) = crate::image::image_bytes_and_fileset(
        &args.binary,
        kuna_analysis::loader::macho_fat::slice_pref(args.slice.as_deref(), args.target.as_deref()),
    )?;
    if kuna_analysis::loader::ihex::recognizes(&bytes) {
        if args.batch.is_some() {
            return Err("xrefs --batch requires an object image, not Intel HEX".into());
        }
        let text = mapped_query(args, &load_program(&load, DriverDefaults::Query)?)?;
        return Ok(crate::output::emit_with_status(&text, 0));
    }
    let file = kuna_analysis::loadimage_object::parse_object(&bytes)
        .map_err(|e| format!("could not parse {}: {e}", args.binary))?;
    let mut prog = load_program(&load, DriverDefaults::Query)?;

    let entries = prog.function_entries_canonical();
    let unflagged = kuna_analysis::listing::kuna_unflaggedcode::unflagged_sections(&file);
    let names = EntryNames {
        entries: entries.iter().map(|entry| (entry.addr.get_offset(), entry.name.clone())).collect(),
        arm: prog.description().starts_with("ARM"),
        unflagged: unflagged.iter().map(|s| (s.start, s.end)).collect(),
    };
    if args.batch.is_none() {
        if let Some(text) = method_query(args, &prog, &names, &args.spec) {
            return Ok(crate::output::emit_with_status(&text, 0));
        }
    }
    let image = ImageQuery {
        args, bytes: &bytes, file: &file, fileset: fileset.as_ref(), names, unflagged,
        seeds: OnceCell::new(), shared: OnceCell::new(), pointers: OnceCell::new(),
    };
    if let Some(requests) = &args.batch {
        return Ok(crate::batch::emit(requests.iter().map(|spec| {
            let answer = image.lookup(&prog, spec).map(|text| (text, None));
            (spec.as_str(), answer)
        })));
    }

    // The operand resolves to an address BEFORE the walk so the walk can be
    // pointed at it: a function whose only inbound edge is an indirect call
    // through a table is in no seed set, and a query about it must not answer
    // "no references" about the very address the caller named. A name several
    // entries carry points the walk at all of them and is settled afterwards,
    // because whether they are one callable is the walk's own finding.
    let resolution = target_address(&prog, Some(&file), &args.spec)?;
    let source = unflagged_source(&file, &image.unflagged, args.direction, &resolution);
    let declared: Vec<u64> = match &resolution {
        Resolution::Settled(spec) if !source.is_empty() && declared_function(&file, spec.addr).is_some() => {
            vec![spec.addr]
        }
        _ => Vec::new(),
    };
    let mut index = kuna_analysis::listing::xrefs::build_with_unflagged_focus(
        &file,
        prog.arch(),
        prog.arch().translate(),
        image.seeds(&prog),
        &resolution.focus(),
        &source,
        &declared,
    );

    let target = resolve_target(&prog, &file, &index, &image.names, resolution.settle(&index)?, args.direction == Direction::To);
    let proof = add_scoped_calls(args, &mut prog, &mut index, &entries, &target);
    let text = image.render(&prog, &index, target, &args.spec, proof);
    Ok(crate::output::emit_with_status(&text, 0))
}

fn method_query(args: &XrefArgs, prog: &ConsoleProgram, names: &EntryNames, spec: &str) -> Option<String> {
    let java_only = !args.instructions && !args.pointers;
    if args.direction == Direction::To
        && (prog.arch().android_jni || java_only)
        && java::is_method(spec)
    {
        let calls = if args.java { java::to(&prog.arch().android_calls.java, spec) } else { Vec::new() };
        let target = Json::Object(vec![
            ("kind".into(), Json::Str("java-method".into())),
            ("key".into(), Json::Str(spec.to_string())),
        ]);
        return Some(java::report(args, prog.arch(), names, target, &calls));
    }
    None
}

struct ImageQuery<'a, 'data> {
    args: &'a XrefArgs,
    bytes: &'a [u8],
    file: &'a object::File<'data>,
    fileset: Option<&'a FilesetMap>,
    names: EntryNames,
    unflagged: Vec<UnflaggedSection>,
    seeds: OnceCell<Vec<u64>>,
    shared: OnceCell<XrefIndex>,
    pointers: OnceCell<kuna_analysis::loader::kuna_dataptrs::DataPointers>,
}

impl ImageQuery<'_, '_> {
    // Method keys are answered from the Java inventory. Only a native
    // lookup should scan executable sections for additional entry points.
    fn seeds(&self, prog: &ConsoleProgram) -> &[u64] {
        self.seeds.get_or_init(|| {
            let inventory: Vec<u64> = self.names.entries.keys().copied().collect();
            kuna_analysis::listing::xrefs::discovery_seeds(
                self.file, &inventory, prog.arch().analysis_funcstart_patterns,
            )
        })
    }

    fn lookup(&self, prog: &ConsoleProgram, spec: &str) -> Result<String, String> {
        if let Some(text) = method_query(self.args, prog, &self.names, spec) {
            return Ok(text);
        }
        let _query = crate::batch::Query::new(prog)?;
        let resolution = target_address(prog, Some(self.file), spec)?;
        let focus = resolution.focus();
        let seeds = self.seeds(prog);
        let build = |addresses: &[u64]| {
            let arch = prog.arch();
            // Full ARM frame recovery can commit a replacement context
            // database. Keep that replacement inside the index build so
            // dropping the query can roll back its original decode journal.
            let _frames = (arch.analysis_armframes && arch.analysis_armframes_full)
                .then(|| arch.translate().context_scope());
            kuna_analysis::listing::xrefs::build_with_unflagged_focus(
                self.file, arch, arch.translate(), seeds, addresses, &[], &[],
            )
        };
        // Executable seeds never enter the pending focus queue, even
        // when undecodable. A seed outside code can add stopped-call
        // evidence, so it still needs a private focused walk.
        let covered = focus.iter().all(|&a| {
            seeds.binary_search(&a).is_ok()
                && matches!(placement(self.file, a), Placement::Code { .. })
        });
        let focused;
        let index = if covered {
            self.shared.get_or_init(|| build(&[]))
        } else {
            focused = build(&focus);
            &focused
        };
        let target = resolve_target(prog, self.file, index, &self.names, resolution.settle(index)?, true);
        if needs_scoped_calls(self.args, prog, &target) {
            return Err(format!("{spec}: query this target separately for scoped PPC32 PIC import proofs"));
        }
        Ok(self.render(prog, index, target, spec, None))
    }

    fn render(
        &self, prog: &ConsoleProgram, index: &XrefIndex, target: Target,
        spec: &str, proof_note: Option<String>,
    ) -> String {
        let (args, names, file, unflagged) = (self.args, &self.names, self.file, &self.unflagged);
        let android_calls = std::rc::Rc::clone(&prog.arch().android_calls);
        let java_calls = if args.java && args.direction == Direction::From {
            java::from(&android_calls, target.addr, index.is_function_entry(target.addr) || names.at(target.addr).is_some())
        } else { Vec::new() };
        if !args.instructions && !args.pointers {
            let target = function_json(target.name.as_deref().unwrap_or(spec), target.addr);
            return java::report(args, prog.arch(), names, target, &java_calls);
        }
        warn_other_entries(index, names, &target);
        let unwalked = unwalked_code(file, index, unflagged);
        let mut coverage =
            coverage_of(prog, file, index, names, &target, args.direction, unwalked, self.fileset);
        coverage.notes.extend(proof_note);
        let function = index.is_function_entry(target.addr) || names.at(target.addr).is_some();
        let rows = instruction_rows(args, index, &target, function);
        if args.instructions {
            coverage.unread = unread_tables(prog, file, index, &target, (args.direction, function, rows.is_empty()));
            let scope = (args.direction, function);
            coverage.notes.extend(unread_tables_note(prog, index, names, &target, scope, &coverage.unread));
        }
        if rows.is_empty() && target.name.is_none() {
            let hint = prog.decimal_address_hint(target.addr);
            coverage.notes.extend(hint.map(|hint| format!("0x{:x} is not mapped in this image{hint}", target.addr)));
        }
        for note in &coverage.notes {
            eprintln!("note: {note}");
        }
        let data = self.pointers.get_or_init(|| kuna_analysis::loader::kuna_dataptrs::data_pointers(file, self.bytes));
        let operands = matches!(
            object::Object::architecture(file),
            object::Architecture::I386 | object::Architecture::X86_64 | object::Architecture::X86_64_X32
        );
        let (pointers, undecided) = if args.pointers {
            data_rows(prog, index, names, &target, args.direction, &data.pointers, operands)
        } else {
            (Vec::new(), 0)
        };
        if undecided > 0 {
            let (noun, holds) = if undecided == 1 { ("pointer", "it holds") } else { ("pointers", "each holds") };
            eprintln!(
                "note: {undecided} data-held {noun} listed as stored: {holds} an odd address in code where the walk neither \
                 decoded an instruction nor knows a function entry at the even address below, so it may name Thumb \
                 code there or the byte at the odd address"
            );
        }
        let data = DataRefs { coverage: data.coverage, reason: data.reason.clone(), rows: pointers };

        if args.json {
            let mut doc = result_json(args, prog, index, names, &target, &rows, &data, &coverage);
            if let Json::Object(fields) = &mut doc {
                if !java_calls.is_empty() { fields.extend(java::fields(&java_calls, names)); }
            }
            format!("{}\n", dumps_indent2(&doc))
        } else {
            let mut text = render_text(args, prog, index, names, &target, &rows, &data);
            if !java_calls.is_empty() { text.push_str(&java::text_rows(&java_calls, names)); }
            text
        }
    }
}

fn instruction_rows<'a>(args: &XrefArgs, index: &'a XrefIndex, target: &Target, function: bool) -> Vec<&'a Xref> {
    let rows = match (args.direction, target.secondary) {
        (Direction::To, Some(space)) => index
            .refs_into_secondary(space, target.addr..target.addr.saturating_add(1))
            .iter()
            .collect(),
        // `--to` answers for the callable, not the literal address: an import
        // reached through a veneer and an IAT/GOT slot is one thing under two
        // names, and which of the two a call site happens to reference is not a
        // distinction the caller asked about (`XrefIndex::refs_to_class`).
        (Direction::To, None) => index.refs_to_class(&target.class),
        (Direction::From, _) if function => index.refs_from_function(target.addr),
        (Direction::From, _) => index.refs_from_instruction(target.addr),
    };
    rows
        .into_iter()
        .filter(|r| args.instructions && (args.kinds.is_empty() || args.kinds.contains(&r.kind)))
        .collect()
}

/// Walk the loader's actual code regions. A memory-only query does not create
/// a code seed (or a code owner) at the queried data address.
fn mapped_query(args: &XrefArgs, prog: &ConsoleProgram) -> Result<String, String> {
    let view = prog.image_view().ok_or("no mapped flash")?;
    let names = EntryNames {
        entries: prog.function_entries_canonical().into_iter().map(|e| (e.addr.get_offset(), e.name)).collect(),
        arm: prog.is_arm32(),
        unflagged: Vec::new(),
    };
    let (resolution, secondary) = match args.spec.split_once(':') {
        Some((name, text)) => {
            let address = crate::disassemble::parse_addr(text)?;
            let at = prog.input_memory_address(name, address)?;
            let space = at.get_space().unwrap();
            let code = prog.arch().manage().get_default_code_space();
            let secondary = (!code.is_some_and(|s| std::rc::Rc::ptr_eq(s, space))).then(|| space.get_index());
            if secondary.is_some() && args.direction == Direction::From {
                return Err("--from needs code; use --to for a reference to data memory".into());
            }
            (Resolution::Settled(TargetSpec { addr: at.get_offset(), name: None, fallback: None }), secondary)
        }
        None => (target_address(prog, None, &args.spec)?, None),
    };
    let focus = if secondary.is_none() { resolution.focus() } else { Vec::new() };
    let mut seeds: Vec<_> = names.entries.keys().copied().collect();
    // A reset vector often jumps to code that no CALL names. On a flash
    // map the selected --from function owns that code, as in the browser.
    // A late focus alone cannot take it back from the jumping function.
    if args.direction == Direction::From {
        seeds.extend(focus.iter().filter(|addr| !names.entries.contains_key(*addr)).copied());
    }
    let index = kuna_analysis::listing::xrefs::build_with_focus_in(
        &view, prog.arch(), prog.arch().translate(), &seeds, &focus,
    );
    let TargetSpec { addr, name, fallback } = resolution.settle(&index)?;
    let by_name = name.is_some() || fallback.is_some();
    let name = if secondary.is_some() { None } else { name.or_else(|| name_at(prog, &index, &names, addr)).or(fallback) };
    let target = Target { addr, secondary, name, by_name, class: BTreeSet::from([addr]), slots: BTreeSet::new() };
    let function = secondary.is_none() && (index.is_function_entry(addr) || names.at(addr).is_some());
    let rows = instruction_rows(args, &index, &target, function);
    let mapped = secondary.is_none() && prog.vma_bytes_mapped(addr);
    let coverage = Coverage {
        decoded: mapped && index.is_decoded(addr),
        placement: if mapped { Placement::Code { section: None } } else { Placement::NoSection },
        unwalked: Vec::new(),
        unread: Vec::new(),
        call_destination_site: None,
        notes: Vec::new(),
    };
    let data = DataRefs {
        coverage: PointerCoverage::Unsupported,
        reason: Some("Intel HEX contains no relocation or pointer metadata".into()),
        rows: Vec::new(),
    };
    Ok(if args.json {
        let doc = result_json(args, prog, &index, &names, &target, &rows, &data, &coverage);
        format!("{}\n", dumps_indent2(&doc))
    } else {
        render_text(args, prog, &index, &names, &target, &rows, &data)
    })
}

/// Scoped proofs mutate the program and the index. Keep them out of a
/// shared walk without excluding ordinary requests on the same image.
fn needs_scoped_calls(args: &XrefArgs, prog: &ConsoleProgram, target: &Target) -> bool {
    let arch = prog.arch();
    arch.analysis_ppc32picimports.scoped()
        && !arch.ppc32_pic_imports.is_empty()
        && args.instructions
        && (args.kinds.is_empty() || args.kinds.contains(&XrefKind::Call))
        && (args.direction == Direction::From
            || target.class.iter().any(|a| arch.ppc32_pic_imports.contains_key(a)))
}

/// Add the `ppc32picimports on` call edges this query can report. Alias classes
/// do not depend on them, so the target is settled first and only the entries
/// whose proofs can produce a row are flowed: every entry for an import slot
/// (`--to`) or an instruction (`--from`), the named function alone for
/// `--from <function>`, none otherwise. Each proof is one budgeted flow; an entry
/// whose flow fails is reported, since its calls are then missing.
fn add_scoped_calls(
    args: &XrefArgs,
    prog: &mut ConsoleProgram,
    index: &mut XrefIndex,
    entries: &[kuna_console::engine::FunctionEntry],
    target: &Target,
) -> Option<String> {
    if !needs_scoped_calls(args, prog, target) {
        return None;
    }
    let selected: Vec<_> = match args.direction {
        Direction::To => entries.iter().collect(),
        Direction::From => {
            let own: Vec<_> =
                entries.iter().filter(|e| e.addr.get_offset() == target.addr).collect();
            if own.is_empty() { entries.iter().collect() } else { own }
        }
    };
    if selected.is_empty() {
        return None;
    }
    let budget = prog.arch().kuna_fn_budget;
    if budget.is_none() {
        let seconds = kuna_console::project::default_fn_budget_seconds(
            args.mode.as_deref().unwrap_or("reliable"),
            true,
        );
        prog.arch_mut().kuna_fn_budget = Some(std::time::Duration::from_secs(seconds));
    }
    let mut failed = Vec::new();
    for entry in &selected {
        let addr = entry.addr.get_offset();
        let size = prog.declared_extent(addr);
        match kuna_decomp::decompile_drive::ppc32_pic_call_bindings(
            prog.arch_mut(),
            &entry.name,
            entry.addr.clone(),
            size,
        ) {
            Ok(calls) => {
                for call in calls {
                    index.add_scoped_call(prog.arch(), addr, call.site, call.import.address);
                }
            }
            Err(_) => failed.push(format!("{} @ 0x{addr:x}", entry.name)),
        }
    }
    prog.arch_mut().kuna_fn_budget = budget;
    let first = failed.first()?;
    Some(format!(
        "ppc32picimports: {} of {} functions could not be flowed (first: {first}); PPC32 PIC import calls they make are not listed",
        failed.len(),
        selected.len()
    ))
}

// --- coverage ----------------------------------------------------------------

/// Whether the walk examined the address the query is about, and the code it
/// was pointed at but did not decode: what tells an empty answer about code
/// apart from an answer about bytes nobody decoded.
struct Coverage {
    decoded: bool,
    placement: Placement,
    /// [`unwalked_code`].
    unwalked: Vec<(u64, String)>,
    /// [`unread_tables`].
    unread: Vec<u64>,
    call_destination_site: Option<u64>,
    notes: Vec<String>,
}

/// The `[start, end)` an explicit `--from` source may be decoded in although
/// its section is not marked as code: the section holding it, when the image
/// maps that memory executable, declares no data object at the address and has
/// a symbol there ([`named_at`]). Empty for `--to`, whose answer is about other
/// code. The walk still decodes the source only if the image says it is code
/// ([`kuna_analysis::listing::xrefs::build_with_unflagged_focus`]): a decoded
/// direct call or branch targets it, or it is an ELF `STT_FUNC`. The symbol is
/// required because a call alone is not evidence there: an instruction decoded
/// in the wrong mode reads as a call into the strings beside the code.
fn unflagged_source(
    file: &object::File,
    unflagged: &[UnflaggedSection],
    direction: Direction,
    resolution: &Resolution,
) -> Vec<(u64, u64)> {
    let Resolution::Settled(spec) = resolution else { return Vec::new() };
    if direction != Direction::From {
        return Vec::new();
    }
    let ranges: Vec<(u64, u64)> = unflagged
        .iter()
        .filter(|s| spec.addr >= s.start && spec.addr < s.end)
        .map(|s| (s.start, s.end))
        .collect();
    if ranges.is_empty() || declared_data(file, spec.addr).is_some() || named_at(file, spec.addr).is_none() {
        return Vec::new();
    }
    ranges
}

#[allow(clippy::too_many_arguments)]
fn coverage_of(
    prog: &ConsoleProgram,
    file: &object::File,
    index: &XrefIndex,
    names: &EntryNames,
    target: &Target,
    direction: Direction,
    unwalked: Vec<(u64, String)>,
    fileset: Option<&FilesetMap>,
) -> Coverage {
    let addr = target.addr;
    let decoded = index.is_decoded(if names.arm { addr & !1 } else { addr });
    let placement = placement(file, addr);
    let elsewhere = fileset.and_then(|map| fileset_note(map, addr, direction));
    let mut notes = Vec::new();
    match direction {
        Direction::From => {
            notes.extend(elsewhere.or_else(|| source_note(file, index, addr, decoded, &placement)))
        }
        Direction::To => {
            notes.extend(elsewhere);
            notes.extend(unwalked_note(prog, index, names, &unwalked));
        }
    }
    let call_destination_site = index.stopped_direct_call_site(addr).filter(|_| {
        direction == Direction::To
            && names.at(addr).is_none()
            && unwalked.iter().any(|(address, _)| *address == addr)
            && declared_data(file, addr).is_none()
    });
    Coverage { decoded, placement, unwalked, unread: Vec::new(), call_destination_site, notes }
}

/// The note for an address of a kernel collection the loaded entry does not
/// map: the walk decodes only the loaded entry, so nothing was decoded at an
/// address another entry holds (`--from`), and the rows are only the loaded
/// entry's references to it (`--to`).
fn fileset_note(map: &FilesetMap, addr: u64, direction: Direction) -> Option<String> {
    let loaded = map.loaded.as_str();
    let owner = map.owner(addr);
    if owner == Some(loaded) {
        return None;
    }
    let consequence = match direction {
        Direction::To => format!("only references made from {loaded} are listed"),
        Direction::From => "nothing was decoded there, so no instruction references are listed".to_string(),
    };
    Some(match owner {
        Some(other) => format!(
            "0x{addr:x} is in the MH_FILESET entry {other}, not in {loaded}, the entry loaded: \
             {consequence}; `--option kernelcache {other}` loads that entry"
        ),
        None => format!(
            "0x{addr:x} is in no MH_FILESET entry's segments (the entry loaded is {loaded}): {consequence}"
        ),
    })
}

/// The call and jump targets in [`unflagged_sections`] the walk did not decode
/// and a symbol names, as `(address, section)`: code a decoded instruction
/// transfers control to, whose own references no answer of this walk contains,
/// and which `--from` it decodes. An unnamed target is left out, as `--from`
/// leaves it undecoded ([`unflagged_source`]).
fn unwalked_code(file: &object::File, index: &XrefIndex, unflagged: &[UnflaggedSection]) -> Vec<(u64, String)> {
    if unflagged.is_empty() {
        return Vec::new();
    }
    index
        .undecoded_flow_targets()
        .filter_map(|at| {
            unflagged.iter().find(|s| at >= s.start && at < s.end).map(|s| (at, s.name.clone()))
        })
        .filter(|&(at, _)| named_at(file, at).is_some())
        .collect()
}

/// Why `--from` lists what it lists: nothing to say about code decoded in a
/// section marked as code, otherwise where the address is and whether anything
/// was decoded there.
fn source_note(
    file: &object::File,
    index: &XrefIndex,
    addr: u64,
    decoded: bool,
    placement: &Placement,
) -> Option<String> {
    let at = format!("0x{addr:x}");
    let evidence = || match (declared_function(file, addr), named_at(file, addr)) {
        (Some(name), _) => format!("the symbol table declares the function {name} there"),
        (None, Some(name)) => format!("a decoded direct call or branch targets the symbol {name} there"),
        (None, None) => "a decoded direct call or branch targets it".to_string(),
    };
    Some(match (placement, decoded) {
        (Placement::Code { .. }, true) => return None,
        (Placement::Unflagged(s), true) => format!(
            "{at} is in {}, which the image maps executable but does not mark as code: it was \
             decoded as code because it was asked about and {} (other queries do not walk it)",
            s.name,
            evidence()
        ),
        (Placement::Unflagged(s), false) => match declared_data(file, addr) {
            Some(name) => format!(
                "{at} is the data object {name} (the symbol table types it as data) in {}, which \
                 is not marked as code: it was not decoded, so no instruction references are listed",
                s.name
            ),
            None if declared_function(file, addr).is_some()
                || (index.is_stopped_flow_target(addr) && named_at(file, addr).is_some()) =>
            {
                format!(
                    "{at} is in {}, which the image maps executable but does not mark as code, \
                     and does not decode as an instruction there: no instruction references are \
                     listed",
                    s.name
                )
            }
            None if index.is_stopped_flow_target(addr) => format!(
                "{at} is in {}, which the image maps executable but does not mark as code: a decoded \
                 direct call or branch targets it, but no symbol names it, so it was not decoded (a \
                 call there is as often an instruction decoded in the wrong mode pointing into \
                 data); `kuna disassemble --as code` reads its bytes as instructions",
                s.name
            ),
            None => format!(
                "{at} is in {}, which the image maps executable but does not mark as code, and \
                 nothing says {at} is code (no decoded direct call or branch targets it, and no \
                 symbol declares a function there): it was not decoded, so no instruction \
                 references are listed; `kuna disassemble --as code` reads its bytes as \
                 instructions",
                s.name
            ),
        },
        (Placement::Code { .. }, false) | (Placement::Unknown, false) => format!(
            "{at} does not start an instruction the walk decodes (it does not decode, or lies \
             inside another instruction): no instruction references are listed"
        ),
        (Placement::Data { section, executable: true }, _) => format!(
            "{at} is in {section}, whose section type holds only data: it was not decoded as code, \
             so no instruction references are listed"
        ),
        (Placement::Data { section, executable: false }, _) => format!(
            "{at} is in {section}, which the image does not map executable: there is no code there, \
             so no instruction references are listed (data_refs lists the pointers the image's \
             relocations store in it)"
        ),
        (Placement::NoSection, _) => format!(
            "{at} is in no section of the image: nothing was decoded there, so no instruction \
             references are listed"
        ),
        (Placement::Unknown, true) => return None,
    })
}

/// What `--to` cannot see: the code [`unwalked_code`] lists.
fn unwalked_note(
    prog: &ConsoleProgram,
    index: &XrefIndex,
    names: &EntryNames,
    unwalked: &[(u64, String)],
) -> Option<String> {
    const LISTED: usize = 3;
    let (&(first, _), _) = unwalked.split_first()?;
    let spell = |&(at, ref section): &(u64, String)| match name_at(prog, index, names, at) {
        Some(name) => format!("0x{at:x} ({name}, in {section})"),
        None => format!("0x{at:x} (in {section})"),
    };
    let mut listed: Vec<String> = unwalked.iter().take(LISTED).map(spell).collect();
    if unwalked.len() > LISTED {
        listed.push(format!("{} more", unwalked.len() - LISTED));
    }
    Some(if unwalked.len() == 1 {
        format!(
            "{} is the target of a decoded call or branch but was not walked: its section is \
             mapped executable but not marked as code. References made from it are not in this \
             answer; `kuna xrefs --from 0x{first:x}` decodes it",
            listed[0]
        )
    } else {
        format!(
            "{} targets of decoded calls or branches were not walked, because their sections are \
             mapped executable but not marked as code: {}. References made from them are not in \
             this answer; `kuna xrefs --from <address>` decodes one",
            unwalked.len(),
            listed.join(", ")
        )
    })
}

/// (kuna `unreadtable`) The computed jumps whose jump table the walk could not
/// read ([`XrefIndex::unread_tables`]) that the answer may be missing code
/// behind: for `--from` a function, the ones it dispatches from; for `--from`
/// such a jump, that jump; for a `--to` that found nothing, every one in the
/// image, since the reference asked about may be made from code only one of
/// them reaches.
fn unread_tables(
    prog: &ConsoleProgram,
    file: &object::File,
    index: &XrefIndex,
    target: &Target,
    (direction, function, empty): (Direction, bool, bool),
) -> Vec<u64> {
    let arch = prog.arch();
    match direction {
        Direction::From if function => index.unread_tables(file, arch, Some(target.addr)),
        Direction::From => index.function_containing(target.addr).map_or_else(Vec::new, |owner| {
            index.unread_tables(file, arch, Some(owner)).into_iter().filter(|&at| at == target.addr).collect()
        }),
        Direction::To if empty => index.unread_tables(file, arch, None),
        Direction::To => Vec::new(),
    }
}

/// How many of [`unread_tables`]' jumps the note and `coverage.unread_tables`
/// name; `coverage.unread_tables_count` counts them all.
const UNREAD_LISTED: usize = 3;

/// The `coverage.notes` sentence for [`unread_tables`]' `sites`.
fn unread_tables_note(
    prog: &ConsoleProgram,
    index: &XrefIndex,
    names: &EntryNames,
    target: &Target,
    (direction, function): (Direction, bool),
    sites: &[u64],
) -> Option<String> {
    let (&first, _) = sites.split_first()?;
    let spell = |at: u64| match owning_function(prog, index, names, at).filter(|_| direction == Direction::To) {
        Some((_, name)) => format!("0x{at:x} in {name}"),
        None => format!("0x{at:x}"),
    };
    let mut listed: Vec<String> = sites.iter().take(UNREAD_LISTED).map(|&at| spell(at)).collect();
    if sites.len() > UNREAD_LISTED {
        listed.push(format!("{} more", sites.len() - UNREAD_LISTED));
    }
    let one = sites.len() == 1;
    let tables = if one {
        "a jump table the walk could not read (its base or its bound is not proven)".to_string()
    } else {
        format!("{} jump tables the walk could not read (their base or bound is not proven)", sites.len())
    };
    let unreached = format!(
        "code only {} was not decoded",
        if one { "that jump reaches" } else { "those jumps reach" }
    );
    let at = listed.join(", ");
    Some(match direction {
        Direction::From if function => format!(
            "{} dispatches through {tables}, at {at}: {unreached}, so references made there are not listed",
            function_name(prog, index, names, target.addr),
        ),
        Direction::From => format!(
            "0x{first:x} is a computed jump through {tables}: its targets were not decoded, so no jump to \
             them is listed"
        ),
        Direction::To if one => format!(
            "the computed jump at {at} dispatches through {tables}: {unreached}, so a reference made there \
             is not in this answer"
        ),
        Direction::To => format!(
            "{} computed jumps dispatch through jump tables the walk could not read (their base or bound is \
             not proven), at {at}: {unreached}, so a reference made there is not in this answer",
            sites.len()
        ),
    })
}

fn coverage_json(prog: &ConsoleProgram, index: &XrefIndex, names: &EntryNames, c: &Coverage) -> Json {
    let (section, code, executable) = match &c.placement {
        Placement::Code { section } => (section.clone(), Some(true), Some(true)),
        Placement::Unflagged(s) => (Some(s.name.clone()), Some(false), Some(true)),
        Placement::Data { section, executable } => (Some(section.clone()), Some(false), Some(*executable)),
        Placement::NoSection => (None, Some(false), None),
        Placement::Unknown => (None, None, None),
    };
    let flag = |b: Option<bool>| b.map_or(Json::Null, Json::Bool);
    Json::Object(vec![
        ("decoded".into(), Json::Bool(c.decoded)),
        ("section".into(), section.map_or(Json::Null, Json::Str)),
        ("code_section".into(), flag(code)),
        ("executable".into(), flag(executable)),
        (
            "unwalked".into(),
            Json::Array(
                c.unwalked
                    .iter()
                    .map(|(at, section)| {
                        let name = name_at(prog, index, names, *at).unwrap_or_else(|| format!("0x{at:x}"));
                        Json::Object(vec![
                            ("name".into(), Json::Str(name)),
                            ("address".into(), Json::Number(at.to_string())),
                            ("address_hex".into(), Json::Str(format!("0x{at:x}"))),
                            ("section".into(), Json::Str(section.clone())),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("unread_tables_count".into(), Json::Number(c.unread.len().to_string())),
        (
            "unread_tables".into(),
            Json::Array(
                c.unread
                    .iter()
                    .take(UNREAD_LISTED)
                    .map(|&at| {
                        Json::Object(vec![
                            ("address".into(), Json::Number(at.to_string())),
                            ("address_hex".into(), Json::Str(format!("0x{at:x}"))),
                            ("function".into(), optional_function_json(owning_function(prog, index, names, at))),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("notes".into(), Json::Array(c.notes.iter().cloned().map(Json::Str).collect())),
    ])
}

// --- data-held pointers -----------------------------------------------------

/// The data-held pointers the query answers, how much of the image's metadata
/// they cover, and why not all of it when they do not.
struct DataRefs {
    coverage: PointerCoverage,
    reason: Option<String>,
    rows: Vec<DataRef>,
}

impl DataRefs {
    /// The metadata each row came from: the source of a complete or partial
    /// list.
    fn source(&self) -> &'static str {
        self.coverage.source().map_or(self.coverage.as_str(), |source| source.as_str())
    }
}

/// One stored pointer: the word's address, the address it holds, and the names
/// of both ends.
struct DataRef {
    slot: u64,
    target: u64,
    width: u8,
    slot_name: Option<String>,
    target_name: Option<String>,
}

/// The stored pointers `--to` answers (each word holding an address of the
/// target's class) or `--from` answers (each word inside the target, when the
/// target is data rather than code: its symbol's extent, else one word).
///
/// With `operands` (x86, whose instructions embed absolute addresses), a word
/// that lies inside a decoded instruction referencing the same address is that
/// instruction's operand and row, not a stored pointer: a 32-bit PE's base
/// relocations list every `push offset f` and `jmp [slot]` in `.text`. A word
/// past the instruction's end (a table in `.text` after a `mov eax, offset f`)
/// stays a pointer, and so does one no decoded instruction covers.
///
/// (kuna) `picpool`: each pointer is filed as the walk files the Thumb pointers
/// it composes ([`XrefIndex::stored_pointer`]), so on 32-bit ARM a Thumb
/// function's stored pointer answers `--to` the function, without bit 0, and
/// an odd pointer outside code, a byte's address, answers `--to` that byte.
/// An odd pointer into code the walk cannot file is a row as stored; the count
/// beside the rows is how many of them are.
fn data_rows(
    prog: &ConsoleProgram,
    index: &XrefIndex,
    names: &EntryNames,
    target: &Target,
    direction: Direction,
    pointers: &[kuna_analysis::loader::kuna_dataptrs::DataPointer],
    operands: bool,
) -> (Vec<DataRef>, usize) {
    let in_code = |vma: u64| {
        prog.sections().iter().any(|&(lo, size, flags)| {
            flags & kuna_sleigh::loadimage::section_flags::CODE != 0 && vma >= lo && vma - lo < size
        })
    };
    let filed: Vec<_> = pointers
        .iter()
        .map(|p| kuna_analysis::loader::kuna_dataptrs::DataPointer {
            target: index.stored_pointer(p.target).unwrap_or(p.target),
            ..*p
        })
        .collect();
    let pointers = filed.as_slice();
    let selected: Vec<_> = match direction {
        Direction::To => pointers.iter().filter(|p| target.class.contains(&p.target)).collect(),
        Direction::From if in_code(target.addr) || index.is_function_entry(target.addr) => Vec::new(),
        Direction::From => {
            let extent = prog
                .global_data_symbols()
                .into_iter()
                .find(|(_, vma, _)| *vma == target.addr)
                .map_or(0, |(_, _, size)| size.max(0) as u64);
            let first = pointers.partition_point(|p| p.slot < target.addr);
            pointers[first..]
                .iter()
                .take_while(|p| p.slot < target.addr.saturating_add(extent.max(u64::from(p.width))))
                .collect()
        }
    };
    let code_space = prog.arch().manage().get_default_code_space().cloned().filter(|_| operands);
    let operand = |p: &kuna_analysis::loader::kuna_dataptrs::DataPointer| {
        let Some(space) = code_space.as_ref() else { return false };
        let end = p.slot.saturating_add(u64::from(p.width));
        (p.slot.saturating_sub(15)..p.slot).any(|at| {
            index.refs_from_instruction(at).iter().any(|r| r.to == p.target)
                && kuna_analysis::listing::decode::decode_one(prog.arch().translate(), at, space, false, false)
                    .is_ok_and(|insn| at.saturating_add(u64::from(insn.len)) >= end)
        })
    };
    let selected: Vec<_> = selected.into_iter().filter(|p| !operand(p)).collect();
    if selected.is_empty() {
        return (Vec::new(), 0);
    }
    let undecided = selected.iter().filter(|p| index.stored_pointer(p.target).is_none()).count();
    let data = prog.global_data_symbols();
    let holder = |slot: u64| -> Option<String> {
        data.iter()
            .filter(|(_, vma, size)| slot >= *vma && slot - vma < (*size).max(1) as u64)
            .max_by_key(|(_, vma, _)| *vma)
            .map(|(name, vma, _)| {
                if *vma == slot { name.clone() } else { format!("{name}+0x{:x}", slot - vma) }
            })
            .or_else(|| name_at(prog, index, names, slot))
    };
    let rows = selected
        .into_iter()
        .map(|p| DataRef {
            slot: p.slot,
            target: p.target,
            width: p.width,
            slot_name: holder(p.slot),
            target_name: name_at(prog, index, names, p.target),
        })
        .collect();
    (rows, undecided)
}

// --- target resolution -------------------------------------------------------

/// Resolve the `--to` / `--from` operand to an address plus a display name.
///
/// A `0x`-prefixed operand is always an address. Anything else is looked up as a
/// symbol FIRST — a function really can be called `abc`, and silently reading
/// that as `0xabc` would answer a question nobody asked — and only falls back to
/// a bare-hex reading when no symbol carries the name.
///
/// A name that identifies several entries never falls through to the symbol
/// table: that would answer for whichever one it happens to hold first, which is
/// the guess the selector model exists to refuse. It is carried out as
/// [`Resolution::Contested`] instead, because an import is routinely two entries
/// under one name and refusing it would be a refusal to answer a question that
/// has exactly one answer.
///
/// A data symbol the image imports is looked up last: it resolves to the
/// lowest slot the loader fills with its address, whatever `importdata` paints.
fn target_address(prog: &ConsoleProgram, file: Option<&object::File>, spec: &str) -> Result<Resolution, String> {
    let spec = spec.trim();
    if let Some(body) = spec.strip_prefix("0x").or_else(|| spec.strip_prefix("0X")) {
        let addr = u64::from_str_radix(body, 16)
            .map_err(|_| format!("invalid address {spec:?}"))?;
        let addr = prog.input_address_offset(addr).map_err(|e| e.explain().to_string())?;
        return Ok(Resolution::Settled(TargetSpec { addr, name: None, fallback: None }));
    }
    match prog.resolve_entry(&EntrySelector::Name(spec.to_string())) {
        Ok(entry) => {
            return Ok(Resolution::Settled(TargetSpec {
                addr: entry.addr.get_offset(),
                name: Some(entry.name),
                fallback: None,
            }))
        }
        Err(error) => {
            if let EntryLookupError::Ambiguous { candidates, .. } = &error {
                return Ok(Resolution::Contested {
                    name: spec.to_string(),
                    candidates: candidates.iter().map(|c| c.addr.get_offset()).collect(),
                    error: error.to_string(),
                });
            }
        }
    }
    if let Some(addr) = prog.lookup_symbol(spec) {
        return Ok(Resolution::Settled(TargetSpec {
            addr: addr.get_offset(),
            name: None,
            fallback: Some(spec.to_string()),
        }));
    }
    if let Some((name, addr, _)) = prog
        .global_data_symbols()
        .into_iter()
        .find(|(name, _, _)| name == spec)
    {
        return Ok(Resolution::Settled(TargetSpec { addr, name: Some(name), fallback: None }));
    }
    if let Some(addr) = prog.lookup_data_alias(spec) {
        return Ok(Resolution::Settled(TargetSpec { addr, name: Some(spec.to_string()), fallback: None }));
    }
    if prog.arch().analysis_ppc32picimports.scoped() {
        if let Some(slot) = prog.arch().ppc32_pic_imports.values().find(|s| s.name == spec) {
            return Ok(Resolution::Settled(TargetSpec { addr: slot.address, name: Some(spec.to_string()), fallback: None }));
        }
    }
    if let Some(file) = file {
        if let Some(&addr) = kuna_analysis::loader::kuna_importdataslots::slots(file, spec).first() {
            return Ok(Resolution::Settled(TargetSpec { addr, name: Some(spec.to_string()), fallback: None }));
        }
    }
    if let Ok(addr) = u64::from_str_radix(spec, 16) {
        let addr = prog.input_address_offset(addr).map_err(|e| e.explain().to_string())?;
        return Ok(Resolution::Settled(TargetSpec { addr, name: None, fallback: None }));
    }
    Err(format!("no symbol named {spec:?} (and it is not an address)"))
}

/// Attach the display name to an address the spec already resolved: whatever the
/// lookup itself knew, else the program's best name for the address, else the
/// spec's own fallback (a symbol names its address even when nothing else does).
///
/// A target selected by name answers for the export, so its class also takes in
/// the PLT stubs the image's own relocations bind to it
/// ([`XrefIndex::export_alias_class`]); one selected by address answers for that
/// address's [`XrefIndex::alias_class`] alone.
fn resolve_target(
    prog: &ConsoleProgram,
    file: &object::File,
    index: &XrefIndex,
    names: &EntryNames,
    spec: TargetSpec,
    to: bool,
) -> Target {
    let TargetSpec { addr, name, fallback } = spec;
    let by_name = name.is_some() || fallback.is_some();
    let mut class =
        if by_name { index.export_alias_class(file, addr) } else { index.alias_class(addr) };
    let name = name.or_else(|| name_at(prog, index, names, addr)).or(fallback);
    let mut import_slots = BTreeSet::new();
    if let Some(name) = name.as_deref().filter(|_| by_name && to) {
        let named = kuna_analysis::loader::kuna_importdataslots::slots(file, name);
        if named.contains(&addr) {
            class.extend(named.iter().copied());
            import_slots.extend(named);
        }
    }
    if by_name && prog.arch().analysis_ppc32picimports.scoped() {
        let slots = &prog.arch().ppc32_pic_imports;
        if !slots.is_empty() && declared_function(file, addr).is_some() {
            class.extend(kuna_analysis::loader::kuna_ppc32_imports::defined_slots(file, addr)
                .filter(|slot| slots.contains_key(slot)));
        } else {
            class.extend(slots.values().filter(|s| Some(&s.name) == name.as_ref()).map(|s| s.address));
        }
    }
    Target { addr, secondary: None, name, class, by_name, slots: import_slots }
}

/// Say on stderr when the name the target was selected by also names a function
/// outside the answered class, so a count that leaves that function's callers
/// out is not mistaken for the whole story.
fn warn_other_entries(index: &XrefIndex, names: &EntryNames, target: &Target) {
    let Some(name) = target.name.as_deref().filter(|_| target.by_name) else { return };
    let others: Vec<String> = names
        .entries
        .iter()
        .filter(|&(&a, n)| n == name && !target.class.contains(&a) && index.is_function_entry(a))
        .map(|(a, _)| format!("0x{a:x}"))
        .collect();
    if !others.is_empty() {
        eprintln!(
            "warning: {name:?} also names {}; this answer is for 0x{:x} only, query that address for the rest",
            others.join(", "),
            target.addr
        );
    }
}

/// The program's best name for `vma`: the canonical function entry there, then a
/// function symbol, then the placeholder of a function only the walk knows, then
/// a named global data object. In executable memory not marked as code the data
/// symbol comes before the placeholder: the image's own name for code linked
/// there (`_middle` in `__TEXT,__const`) is the better one. `None` when nothing
/// names it.
fn name_at(prog: &ConsoleProgram, index: &XrefIndex, names: &EntryNames, vma: u64) -> Option<String> {
    let data_symbol = || {
        prog.global_data_symbols()
            .into_iter()
            .find(|(_, addr, _)| *addr == vma)
            .map(|(name, _, _)| name)
    };
    let unflagged = names.in_unflagged(vma);
    names.at(vma)
        .map(|(_, name)| name.to_string())
        .or_else(|| prog.function_named_at(vma))
        .or_else(|| prog.arch().analysis_ppc32picimports.scoped().then(||
            prog.arch().ppc32_pic_imports.get(&vma).map(|s| s.name.clone())).flatten())
        .or_else(|| unflagged.then(data_symbol).flatten())
        // The walk discovers functions the engine's inventory does not carry (it
        // follows the call graph out of its seeds), and a row that names one must
        // still name it rather than answer `null`.
        .or_else(|| {
            index.is_function_entry(vma).then(|| default_function_name(prog, vma))
        })
        .or_else(|| (!unflagged).then(data_symbol).flatten())
}

/// The function `vma` lies in, as `(entry, name)`: the walk's own attribution
/// first (it knows which entry's descent reached the instruction), then the
/// engine's inventory for an address the walk never decoded.
fn owning_function(prog: &ConsoleProgram, index: &XrefIndex, names: &EntryNames, vma: u64) -> Option<(u64, String)> {
    let entry = index.function_containing(vma).or_else(|| names.at(vma).map(|(address, _)| address))?;
    Some((entry, function_name(prog, index, names, entry)))
}

/// A scoped edge belongs to the entry that proved it, not the nearest symbol.
/// An incoming query has no unique owner when multiple entries prove the edge.
fn source_function(
    prog: &ConsoleProgram, index: &XrefIndex, names: &EntryNames,
    edge: &Xref, context: Option<u64>,
) -> Option<(u64, String)> {
    if edge.kind == XrefKind::Call {
        if let Some(callers) = index.scoped_callers(edge.from, edge.to) {
            let entry = context.filter(|entry| callers.contains(entry))
                .or_else(|| if callers.len() == 1 { callers.first().copied() } else { None })?;
            return Some((entry, function_name(prog, index, names, entry)));
        }
    }
    owning_function(prog, index, names, edge.from)
}

/// The display name for a function entry, falling back to the engine's own
/// placeholder (`sub_<addr>`) so a row is never nameless.
fn function_name(prog: &ConsoleProgram, index: &XrefIndex, names: &EntryNames, entry: u64) -> String {
    name_at(prog, index, names, entry).unwrap_or_else(|| default_function_name(prog, entry))
}

// --- rendering ---------------------------------------------------------------

/// Keep a memory identifier alongside the number: a reference into SRAM does
/// not name the function at the same numeric address in flash.
#[derive(Clone, Copy)]
struct DisplayAddress<'a> {
    value: u64,
    space: Option<&'a str>,
}

fn display_address(prog: &ConsoleProgram, offset: u64, secondary: Option<i32>) -> DisplayAddress<'_> {
    match secondary.and_then(|i| prog.arch().manage().get_space(i)) {
        Some(space) => DisplayAddress {
            value: offset / u64::from(space.get_word_size()),
            space: Some(space.get_name()),
        },
        None => DisplayAddress { value: prog.output_code_offset(offset), space: None },
    }
}

impl std::fmt::Display for DisplayAddress<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(name) = self.space {
            write!(f, "{name}:")?;
        }
        write!(f, "0x{:x}", self.value)
    }
}

fn optional_function_json(f: Option<(u64, String)>) -> Json {
    match f {
        Some((addr, name)) => function_json(&name, addr),
        None => Json::Null,
    }
}

/// Build the `xrefs --json` document.
///
/// Each row carries BOTH ends of the edge explicitly (`from_address` /
/// `to_address` and their functions) plus `address`, which is the end the query
/// did not already name: the referencing site for `--to`, the referenced
/// location for `--from`. A consumer can read either shape without knowing the
/// direction it asked for.
#[allow(clippy::too_many_arguments)]
fn result_json(
    args: &XrefArgs,
    prog: &ConsoleProgram,
    index: &XrefIndex,
    names: &EntryNames,
    target: &Target,
    rows: &[&Xref],
    data: &DataRefs,
    coverage: &Coverage,
) -> Json {
    let xrefs = Json::Array(
        rows.iter()
            .map(|r| {
                let from = prog.output_code_offset(r.from);
                let to = display_address(prog, r.to, r.secondary);
                let other = match args.direction {
                    Direction::To => from,
                    Direction::From => to.value,
                };
                let mut fields = vec![
                    ("address".into(), Json::Number(other.to_string())),
                    ("address_hex".into(), Json::Str(format!("0x{other:x}"))),
                    ("kind".into(), Json::Str(r.kind.as_str().to_string())),
                    ("from_address".into(), Json::Number(from.to_string())),
                    ("from_address_hex".into(), Json::Str(format!("0x{from:x}"))),
                    ("to_address".into(), Json::Number(to.value.to_string())),
                    ("to_address_hex".into(), Json::Str(format!("0x{:x}", to.value))),
                    (
                        "from_function".into(),
                        optional_function_json(row_function(args, prog, index, names, target, r)),
                    ),
                    (
                        "to_function".into(),
                        if to.space.is_some() {
                            Json::Null
                        } else {
                            optional_function_json(owning_function(prog, index, names, r.to)
                                .map(|(at, name)| (prog.output_code_offset(at), name)))
                        },
                    ),
                    ("instruction".into(), Json::Str(r.instruction.to_string())),
                ];
                if let Some(name) = to.space {
                    fields.push(("to_space".into(), Json::Str(name.to_string())));
                    if args.direction == Direction::From {
                        fields.push(("space".into(), Json::Str(name.to_string())));
                    }
                }
                Json::Object(fields)
            })
            .collect(),
    );
    let location = display_address(prog, target.addr, target.secondary);
    let mut target_fields = vec![
        (
            "name".into(),
            target.name.clone().map(Json::Str).unwrap_or(Json::Null),
        ),
        ("address".into(), Json::Number(location.value.to_string())),
        ("address_hex".into(), Json::Str(format!("0x{:x}", location.value))),
        (
            "aliases".into(),
            Json::Array(
                aliases(target)
                    .into_iter()
                    .map(|a| {
                        let import = target.name.clone().filter(|_| target.slots.contains(&a));
                        function_json(
                            &import.or_else(|| name_at(prog, index, names, a)).unwrap_or_else(|| format!("0x{a:x}")),
                            a,
                        )
                    })
                    .collect(),
            ),
        ),
    ];
    if let Some(name) = location.space {
        target_fields.push(("space".into(), Json::Str(name.to_string())));
    }
    let calls_selected = args.instructions && (args.kinds.is_empty() || args.kinds.contains(&XrefKind::Call));
    if let Some(site) = coverage.call_destination_site.filter(|_| calls_selected) {
        target_fields.push((
            "call_destination_candidate".into(),
            Json::Object(vec![
                ("reason".into(), Json::Str("unflagged_executable_section".into())),
                ("call_site".into(), Json::Number(site.to_string())),
                ("call_site_hex".into(), Json::Str(format!("0x{site:x}"))),
            ]),
        ));
    }
    Json::Object(vec![
        ("binary".into(), Json::Str(args.binary.clone())),
        ("target".into(), Json::Object(target_fields)),
        ("direction".into(), Json::Str(args.direction.as_str().to_string())),
        ("count".into(), Json::Number(rows.len().to_string())),
        ("coverage".into(), coverage_json(prog, index, names, coverage)),
        ("xrefs".into(), xrefs),
        ("data_refs_coverage".into(), Json::Str(data.coverage.as_str().to_string())),
        ("data_refs_reason".into(), data.reason.clone().map_or(Json::Null, Json::Str)),
        ("data_refs_count".into(), Json::Number(data.rows.len().to_string())),
        ("data_refs".into(), data_refs_json(data)),
    ])
}

/// The `data_refs` rows: each stored pointer's word (`from_address`, and the
/// data object holding it) and the address it holds (`to_address`, and its
/// name), with `kind` `pointer` and the metadata that listed it as `source`.
fn data_refs_json(data: &DataRefs) -> Json {
    let name = |n: &Option<String>| n.clone().map(Json::Str).unwrap_or(Json::Null);
    Json::Array(
        data.rows
            .iter()
            .map(|r| {
                Json::Object(vec![
                    ("kind".into(), Json::Str("pointer".into())),
                    ("from_address".into(), Json::Number(r.slot.to_string())),
                    ("from_address_hex".into(), Json::Str(format!("0x{:x}", r.slot))),
                    ("from_name".into(), name(&r.slot_name)),
                    ("to_address".into(), Json::Number(r.target.to_string())),
                    ("to_address_hex".into(), Json::Str(format!("0x{:x}", r.target))),
                    ("to_name".into(), name(&r.target_name)),
                    ("width".into(), Json::Number(r.width.to_string())),
                    ("source".into(), Json::Str(data.source().to_string())),
                ])
            })
            .collect(),
    )
}

/// The human surface: a `#` header naming the query, then one tab-separated row
/// per reference.  `--to` rows lead with the referencing site and name the
/// function it sits in; `--from` rows lead with the referenced location and name
/// the site the reference was made from.
fn render_text(
    args: &XrefArgs,
    prog: &ConsoleProgram,
    index: &XrefIndex,
    names: &EntryNames,
    target: &Target,
    rows: &[&Xref],
    data: &DataRefs,
) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let location = display_address(prog, target.addr, target.secondary);
    let label = match &target.name {
        Some(name) => format!("{name} @ {location}"),
        None => location.to_string(),
    };
    let plural = if rows.len() == 1 { "reference" } else { "references" };
    let _ = writeln!(
        out,
        "# {} {plural} {} {label}",
        rows.len(),
        args.direction.as_str()
    );
    // Say which other address the answer was taken over, so a count that does not
    // match a raw disassembly grep of the target explains itself on the spot.
    let import = index.alias_class(target.addr);
    for a in aliases(target) {
        if target.slots.contains(&a) {
            let _ = writeln!(out, "# same import at 0x{a:x} - another slot holding its address");
            continue;
        }
        let (what, how) = if index.is_export_stub(target.addr, a) {
            ("export", "its own PLT stub")
        } else if index.stub_peer(a).is_some() {
            (if index.enters_export_stub(a) { "export" } else { "import" }, "the other entry of its PLT stub, for callers in the other instruction set")
        } else if import.contains(&a) {
            ("import", "a forwarding veneer and the pointer slot it jumps through")
        } else if index.veneer_slot(a).is_some() {
            ("export", "its own PLT stub")
        } else {
            ("export", "the GOT slot its PLT stub jumps through")
        };
        let _ = writeln!(
            out,
            "# same {what} at 0x{a:x} ({}) - {how}",
            name_at(prog, index, names, a).unwrap_or_else(|| "-".into())
        );
    }
    for r in rows {
        match args.direction {
            Direction::To => {
                let _ = writeln!(
                    out,
                    "0x{:x}\t{}\t{}\t{}",
                    prog.output_code_offset(r.from),
                    r.kind.as_str(),
                    site_label(prog.output_code_offset(r.from), row_function(args, prog, index, names, target, r)),
                    r.instruction
                );
            }
            Direction::From => {
                let _ = writeln!(
                    out,
                    "{}\t{}\t{}\t@0x{:x}\t{}",
                    display_address(prog, r.to, r.secondary),
                    r.kind.as_str(),
                    r.secondary.is_none().then(|| name_at(prog, index, names, r.to)).flatten().unwrap_or_else(|| "-".into()),
                    prog.output_code_offset(r.from),
                    r.instruction
                );
            }
        }
    }
    let plural = if data.rows.len() == 1 { "pointer" } else { "pointers" };
    let direction = args.direction.as_str();
    let reason = data.reason.as_deref().unwrap_or("-");
    match data.coverage {
        PointerCoverage::Partial(source) if args.pointers => {
            let _ = writeln!(
                out,
                "# {} data-held {plural} {direction} {label} ({}, partial: {reason})",
                data.rows.len(),
                source.as_str()
            );
        }
        PointerCoverage::Unsupported if args.pointers => {
            let _ = writeln!(out, "# data-held pointers {direction} {label} not listed (unsupported: {reason})");
        }
        _ if !data.rows.is_empty() => {
            let _ = writeln!(
                out,
                "# {} data-held {plural} {direction} {label} ({})",
                data.rows.len(),
                data.coverage.as_str()
            );
        }
        _ => {}
    }
    for r in &data.rows {
        let named = |n: &Option<String>| n.clone().unwrap_or_else(|| "-".into());
        match args.direction {
            Direction::To => {
                let _ = writeln!(out, "0x{:x}\tpointer\t{}", r.slot, named(&r.slot_name));
            }
            Direction::From => {
                let _ = writeln!(
                    out,
                    "0x{:x}\tpointer\t{}\t@0x{:x}",
                    r.target,
                    named(&r.target_name),
                    r.slot
                );
            }
        }
    }
    out
}

/// The addresses other than the target's own that name the same callable: the
/// pointer slot a forwarding veneer jumps through, the veneers that jump through
/// a slot, or an export's own PLT stub and its slot; or the other slots holding
/// a data import's address. Empty for almost everything.
fn aliases(target: &Target) -> Vec<u64> {
    target.class.iter().copied().filter(|&a| a != target.addr).collect()
}

/// The function a row's source belongs to, shared by the JSON and text
/// renderers: a `--from` query names the entry whose proof it asks about.
fn row_function(
    args: &XrefArgs,
    prog: &ConsoleProgram,
    index: &XrefIndex,
    names: &EntryNames,
    target: &Target,
    edge: &Xref,
) -> Option<(u64, String)> {
    let context = (args.direction == Direction::From).then_some(target.addr);
    source_function(prog, index, names, edge, context)
        .map(|(at, name)| (prog.output_code_offset(at), name))
}

/// `name+0xoff` for an address inside its owning function; the bare address
/// when nothing owns it.
fn site_label(vma: u64, owner: Option<(u64, String)>) -> String {
    match owner {
        Some((entry, name)) if entry == vma => name,
        Some((entry, name)) if entry < vma => format!("{name}+0x{:x}", vma - entry),
        Some((entry, name)) => format!("{name}-0x{:x}", entry - vma),
        None => format!("0x{vma:x}"),
    }
}

// --- argument parsing --------------------------------------------------------

fn parse_args(argv: &[String]) -> Result<XrefArgs, String> {
    let mut binary: Option<String> = None;
    let mut specs = Vec::new();
    let mut batch = false;
    let mut json = false;
    let mut kinds: Vec<XrefKind> = Vec::new();
    let mut pointer_kind = false;
    let mut java_kind = false;
    let mut options: Vec<(String, String)> = Vec::new();
    let mut mode: Option<String> = None;
    let mut slice: Option<String> = None;
    let mut target: Option<String> = None;
    let mut sleighpath: Option<String> = None;
    let mut isa = None;

    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        match a {
            "--json" => json = true,
            "--batch" => batch = true,
            "--to" | "--from" => {
                let dir = if a == "--to" { Direction::To } else { Direction::From };
                specs.push((dir, take(argv, &mut i, a)?));
            }
            "--kind" => {
                let v = take(argv, &mut i, "--kind")?;
                for k in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    if k.eq_ignore_ascii_case("pointer") {
                        pointer_kind = true;
                    } else if k.eq_ignore_ascii_case("java-call") {
                        java_kind = true;
                    } else {
                        kinds.push(parse_kind(k)?);
                    }
                }
            }
            "--option" => options.push(crate::args::take_option(argv, &mut i)?),
            "--mode" => mode = Some(take(argv, &mut i, "--mode")?),
            "--isa" => isa = kuna_console::engine::ArmIsa::parse(&take(argv, &mut i, "--isa")?)?,
            "--slice" => slice = Some(take(argv, &mut i, "--slice")?),
            "--target" => target = Some(take(argv, &mut i, "--target")?),
            "--sleighpath" => sleighpath = Some(take(argv, &mut i, "--sleighpath")?),
            "-h" | "--help" => {
                usage();
                std::process::exit(0);
            }
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ => {
                if binary.is_none() {
                    binary = Some(a.to_string());
                } else {
                    return Err(format!("unexpected argument {a:?}"));
                }
            }
        }
        i += 1;
    }

    let binary = binary.ok_or("xrefs requires <binary>")?;
    if batch && (!json || specs.iter().any(|(dir, _)| *dir != Direction::To)) {
        return Err("xrefs --batch requires --json and only --to requests".into());
    }
    if !batch && specs.len() > 1 {
        return Err("--to and --from are mutually exclusive".into());
    }
    let (direction, spec) = specs.first().cloned().ok_or("xrefs requires --to <target> or --from <target>")?;
    let batch = batch.then(|| specs.into_iter().map(|(_, target)| target).collect());
    let all = !pointer_kind && !java_kind && kinds.is_empty();
    let pointers = pointer_kind || all;
    let instructions = !kinds.is_empty() || all;
    let java = java_kind || all || kinds.contains(&XrefKind::Call);
    Ok(XrefArgs {
        binary,
        spec,
        batch,
        direction,
        json,
        kinds,
        instructions,
        pointers,
        java,
        options,
        mode,
        slice,
        target,
        sleighpath,
        isa,
    })
}

fn parse_kind(k: &str) -> Result<XrefKind, String> {
    match k.to_ascii_lowercase().as_str() {
        "call" => Ok(XrefKind::Call),
        "jump" => Ok(XrefKind::Jump),
        "data" => Ok(XrefKind::Data),
        "read" => Ok(XrefKind::Read),
        "write" => Ok(XrefKind::Write),
        other => Err(format!("unknown --kind {other:?} (call, jump, data, read, write, pointer, java-call)")),
    }
}

fn usage() {
    eprintln!(
        "usage: kuna xrefs <binary> (--to <name|0xaddr> | --from <name|0xaddr>) [--json] \\\n\
         \x20                  [--kind call,jump,data,read,write,pointer,java-call] [--mode auto|reliable|aggressive|fast] \\\n\
         \x20                  [--option N V].. [--isa auto|arm|thumb] [--slice ARCH] [--target T] [--sleighpath D]\n\
         \n\
         --batch --json accepts repeated --to on one object image. Each results item\n\
         gives index, request, status, error and the single-query result. Failures\n\
         leave later requests intact and make the command exit 1.\n\
         \n\
         --to    everything that references the target (call sites, branches, data references).\n\
         \x20       An import is one callable under two addresses -- a forwarding veneer and the\n\
         \x20       IAT/GOT slot it jumps through -- and both answer the same; target.aliases\n\
         \x20       names the other one. A name also answers over the export's own PLT stub\n\
         \x20       when the library calls it through one.\n\
         On Android ELF, --to 'Ldemo/Player;->seek(I)V' lists native calls to that Java lookup.\n\
         --from  everything the target references (its callees and the data it touches)\n\
         \n\
         `pointer` rows are words the image stores in its data that hold the target's\n\
         address (--to) or that lie in the target (--from), as its rebase/relocation\n\
         metadata lists them. data_refs_coverage names that metadata when kuna read\n\
         all of it (chained-fixups, rebase-opcodes, dynamic-relocations,\n\
         base-relocations); otherwise it is `partial` (some of it could not be read;\n\
         the rows are the rest), `unsupported` (metadata kuna does not read, such as a\n\
         MIPS image's or a relocatable object's) or `none` (the image keeps none, as a\n\
         non-PIE ELF), and data_refs_reason says why. Only a complete list that is\n\
         empty means no stored pointer holds the address.\n\
         \n\
         An explicit --from source in memory the image maps executable is decoded even\n\
         when its section is not marked as code (a function in __TEXT,__const), if\n\
         decoded code calls it or an ELF symbol declares a function there; coverage\n\
         says whether the target was decoded, its section, and the called code the\n\
         walk did not decode (unwalked), with notes also printed on stderr.\n\
         \n\
         --json emits {{binary,target:{{name,address,address_hex,aliases,call_destination_candidate?}},direction,count,\n\
         coverage:{{decoded,section,code_section,executable,unwalked,notes}},\n\
         xrefs:[{{address,address_hex,kind,from_function,to_function,instruction,..}}],\n\
         data_refs_coverage,data_refs_reason,data_refs_count,data_refs:[{{kind,from_address,from_name,\n\
         to_address,to_name,width,source,..}}]}};\n\
         without it, one tab-separated row each."
    );
}
