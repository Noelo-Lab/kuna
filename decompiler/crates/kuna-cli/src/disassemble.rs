//! `kuna disassemble` — the instruction listing.
//!
//! ```text
//!   kuna disassemble <binary> <name|0xaddr|0xstart-0xend> [--addr] [--as VIEW]
//!                    [--count N] [--bytes N] [--json] [--mode MODE]
//!                    [--option N V].. [--isa auto|arm|thumb] [--slice ARCH] [--target T] [--sleighpath D]
//!                    [--raw-image --target T --base ADDRESS] [--raw-region SPACE:BASE:MODE:FILE]...
//!   kuna read <binary> <name|0xaddr|0xstart-0xend> ...   # the same, --as data
//! ```
//!
//! The floor an RE agent falls back to when the ceiling gives way. Three
//! independent testers in the RE loop (`docs/re-pipeline.md`) reached for
//! `kuna disassemble` **after** decompilation had already failed them — a
//! function with no recovered body, a `switch(0)` dispatcher, an indirect call
//! through a decrypted stack buffer — and got `unknown subcommand`. Every one of
//! them then left kuna for `objdump -d`, which is also why the bundled
//! `outlining` skill tells agents to shell out for addresses.
//!
//! ## Expose, do not reinvent
//!
//! The engine has disassembled every instruction it ever lifted; nothing here
//! decodes anything itself. Each row comes from
//! [`ConsoleProgram::disassemble_at_into`] — the same
//! `Translate::print_assembly` seam the console's own `disassemble` command
//! (`IfcPrintdisasm`, `kuna-console/src/ifacedecomp.rs`) and the
//! `decompile-project` `.asm` export already print, so a mnemonic that differs
//! from theirs is a lifter difference, not a formatting one. The bytes are the
//! load image's own (`ConsoleProgram::read_bytes_into`).
//!
//! What the console command could not supply is the *range*. Its no-argument
//! form asks the loaded `Funcdata` for its size, which is `0` until a decompile
//! has run, so `load function main; disassemble` prints a header and no
//! instructions; its two-address form needs both ends spelled out, and the CLI
//! never reached it at all. This command resolves the extent instead: a name (or
//! a discovered entry address) lists that function's inventory extent
//! (`ConsoleProgram::function_extent_at`, the same clip `kuna functions` reports
//! as `size`), and a raw address that no function owns lists a fixed window —
//! which is the case that matters for a data blob or a region decompilation
//! refused to enter.
//!
//! ## Not an engine change
//!
//! Like `kuna xrefs`, this is a **query**: it loads the binary once through the
//! in-process seam `decompile-all` uses ([`crate::decompile_all::load_program`],
//! i.e. `bootstrap_from_object` → `commit_pending_analysis`) with the inventory
//! driver defaults, decodes, and prints. Nothing is committed into the engine,
//! no decompilation runs, and no emitted C changes.
//!
//! Bytes that do not decode are not skipped and not guessed at: they are listed
//! as `.byte` rows, so a listing that walked into data says so in place rather
//! than silently stopping. On an architecture whose instructions must be
//! aligned, one such row runs to the next alignment boundary, because that is
//! the only place code can resume (`kuna_console::disasm`).
//!
//! ## Where a straight line is the wrong walk
//!
//! Decoding forward from one end is a guess that every byte in the range starts
//! an instruction or is inside one, and hand-written or obfuscated code breaks
//! it deliberately: an `EB 01` jumps over one junk byte, and from that byte on
//! the listing is a decode of instructions the program never executes. It does
//! not merely lose a row — it invents calls and out-of-image jumps that are not
//! in the bytes (`docs/re-needs/linear-disassembly-silently-skips.md`).
//!
//! Two answers. The listing always reports the addresses its OWN branches name
//! that no row of it starts at ([`kuna_console::disasm::skipped_targets`]), because a decode a byte
//! out of phase is spelled exactly like one that is not. And `--follow` decodes
//! from every address the flow from the start reaches (`kuna_console::disasm`), filling
//! what flow never reaches with the same straight-line walk, so it never lists
//! less than the plain listing does. Where two reachable paths read the same
//! bytes as different instructions, `--follow` lists both rows: that is what the
//! bytes mean, and dropping either would be a guess. A target `--follow` still
//! has no row for is reported with the reason that is true of it
//! ([`kuna_console::disasm::Skip`]) — named only by bytes no flow reaches, not an
//! instruction, past the window's end, or past the row budget — never as one it
//! decoded from.
//!
//! ## Two views, because a data address is not an instruction stream
//!
//! Listing a data blob as instructions is worse than useless: an RE agent that
//! asked kuna for the encoded globals at `0x100003f30` got `ADD byte ptr
//! [RCX],AL` / `OR CL,byte ptr [RBX]` back — a decode of `00 01 02 03 ..` that is
//! correct in the translator and a lie about the program. It went to `xxd`, which
//! is the friction this view removes (`docs/re-needs/cli-mode-read-raw.md`).
//!
//! So the target picks its own rendering. `--as auto` (the default) asks the
//! loader which section the start address is in: a section carrying `DATA`
//! without `CODE` renders as a hexdump — address, bytes, ASCII gutter, and a
//! contiguous `hex` string in `--json` — and says on stderr why it did.
//! `--as code` and `--as data` override it in either direction, because a packer
//! puts real code in `.data` and a compiler puts real data in `__TEXT`. Nothing
//! about the decode changes: the same walk, the same bytes, a different view of
//! them.

mod fixups;
mod provenance;
pub(crate) mod raw_pcode;

use std::collections::BTreeMap;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_console::disasm::{
    self, hex, mapped_run_end, read_upto, CodeWalk, Row, Skip, Window, DERIVED_INSTRUCTION_CAP,
};
use kuna_console::engine::{ConsoleProgram, EntryLookupError, EntrySelector};
use kuna_sleigh::loadimage::section_flags;

use crate::args::take_value as take;
use crate::decompile::looks_like_addr;
use crate::decompile_all::{load_program, mode_options_for_binary, Args, DriverDefaults, RawRegion};
use crate::jsonfmt::{dumps_indent2, Json};

/// How much to list from an address that lies inside no known function extent:
/// an unmapped-by-the-inventory blob, a decrypted payload dumped to a file, a
/// region the decompiler refused. Enough to see what is there, small enough to
/// read; `--count`/`--bytes`/an explicit range override it.
const DEFAULT_WINDOW_BYTES: u64 = 64;


/// The same safety stop for a byte listing nobody sized, in hexdump rows.
const DERIVED_ROW_CAP: usize = DERIVED_INSTRUCTION_CAP;

/// How many bytes one hexdump row covers — the `xxd` width an RE agent's eye is
/// already calibrated to.
const HEXDUMP_ROW_BYTES: usize = 16;


/// How many skipped branch targets [`skipped_note`] spells out before it counts
/// the rest. Three is the whole crop on the witness (a 70-instruction listing of
/// `EB 01` jump-over-junk idioms), so a note that names six is a note that names
/// them all on anything but a listing already beyond reading.
const SKIPPED_NOTE_ADDRS: usize = 6;


/// What to render at the target.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum View {
    /// Decoded instructions.
    Code,
    /// The bytes themselves, as a hexdump.
    Data,
}

/// `--as`: what the caller asked for, before the program gets a say.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ViewRequest {
    /// Let the loader's section flags choose ([`choose_view`]).
    Auto,
    Code,
    Data,
}

/// The parsed command line.
#[derive(Clone)]
pub(crate) struct DisArgs {
    pub(crate) binary: String,
    /// The target operand: a symbol name, an address, or a `start-end` range.
    pub(crate) spec: String,
    /// `--addr`: read `spec` as an address even when it is bare hex.
    pub(crate) by_address: bool,
    /// `--as code|data|auto`. `None` is the command's own default — `Auto` for
    /// `kuna disassemble`, `Data` for `kuna read`.
    pub(crate) view: Option<ViewRequest>,
    /// `--count N`: stop after N instructions.
    pub(crate) count: Option<usize>,
    /// `--bytes N`: stop after N bytes.
    pub(crate) bytes: Option<u64>,
    /// `--follow`: decode from every address the range's own branches name, not
    /// only from one end (`kuna_console::disasm::walk`).
    pub(crate) follow: bool,
    /// Direct call site -> assumed no-return destination, in displayed CODE units.
    noreturn: BTreeMap<u64, u64>,
    pub(crate) json: bool,
    pub(crate) options: Vec<(String, String)>,
    /// `--define-function <start[-end][=name] | @file>` (repeatable): declared
    /// function boundaries, applied at load so `disassemble <name>` resolves a
    /// name the image never carried and the walk stops at the declared end.
    pub(crate) func_decls: Vec<crate::funcdecl::FuncDecl>,
    pub(crate) mode: Option<String>,
    pub(crate) slice: Option<String>,
    pub(crate) target: Option<String>,
    pub(crate) sleighpath: Option<String>,
    pub(crate) isa: Option<kuna_console::engine::ArmIsa>,
    /// Raw file offset zero, in the target's CODE units.
    pub(crate) raw_base: Option<u64>,
    pub(crate) raw_regions: Vec<RawRegion>,
}

/// Where the walk starts, where it stops, and what the program calls the start.
struct Region {
    start: u64,
    /// Exclusive stop. `None` when only `--count` bounds the walk.
    end: Option<u64>,
    name: Option<String>,
    /// Was the stop derived from the inventory rather than asked for?
    derived: bool,
    /// Did the target resolve to a discovered function entry? Such a target is
    /// code by definition, whatever section it was linked into.
    from_entry: bool,
    /// (kuna, `disassembly-fabricates-zero-byte`) Exclusive end of the mapped
    /// run holding [`Self::start`] ([`mapped_run_end`]) — a bound the image
    /// imposes rather than one the caller asked for. `None` where the loader
    /// publishes no segment map and there is nothing to bound the walk with.
    mapped_end: Option<u64>,
    /// Present only for a named non-code memory in a data read.
    memory: Option<Rc<AddrSpace>>,
    /// The walk uses byte offsets; the CLI displays target addresses.
    word_size: u64,
}

impl Region {
    /// The walker's view of this region ([`kuna_console::disasm::walk`]).
    fn window(&self) -> Window {
        Window { start: self.start, end: self.end, derived: self.derived, mapped_end: self.mapped_end }
    }

    /// Where the walk actually stops: the tighter of the caller's own stop and
    /// the end of mapped memory.
    fn stop(&self) -> Option<u64> {
        self.window().stop()
    }

    /// Could the caller's own request have run past the end of mapped memory?
    /// True for an unbounded `--count` walk, which has no byte stop at all.
    fn reaches_past_image(&self) -> bool {
        self.mapped_end.is_some_and(|mapped| self.end.is_none_or(|end| end > mapped))
    }

    fn address(&self, offset: u64) -> u64 {
        offset / self.word_size
    }

    fn end_address(&self, offset: u64) -> u64 {
        offset.div_ceil(self.word_size)
    }
}



/// One hexdump row: up to [`HEXDUMP_ROW_BYTES`] bytes of the image.
struct DataRow {
    addr: u64,
    bytes: Vec<u8>,
}

impl DataRow {
    /// Contiguous lowercase hex — the spelling that pastes into another tool,
    /// and the one `--json` reports (per row and, concatenated, for the span).
    fn hex(&self) -> String {
        hex(&self.bytes)
    }

    /// The same bytes space-separated (`xxd -g1`), for the human column, where a
    /// 32-character run of hex is unreadable.
    fn grouped(&self) -> String {
        self.bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
    }

    /// The printable-ASCII gutter; every other byte is a `.`, `xxd`-style.
    fn ascii(&self) -> String {
        self.bytes
            .iter()
            .map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '.' })
            .collect()
    }
}


/// What the command produced: the document for stdout, plus the notes that
/// belong on stderr. A note never enters the document, so `--json` stays
/// machine-readable — it is repeated in the JSON's own `notes` array instead.
pub(crate) struct Listing {
    pub(crate) text: String,
    pub(crate) notes: Vec<String>,
}

/// `kuna disassemble` entry point.
pub fn run(argv: &[String]) -> i32 {
    run_as(argv, ViewRequest::Auto)
}

/// `kuna read` entry point — the same query with the byte view as its default,
/// so an agent that wants the bytes of a data address does not have to know that
/// the command for it is spelled `disassemble`. An explicit `--as code` still
/// wins, because the two spellings are one command.
pub fn run_read(argv: &[String]) -> i32 {
    run_as(argv, ViewRequest::Data)
}

fn run_as(argv: &[String], default_view: ViewRequest) -> i32 {
    let mut args = match parse_args(argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            usage();
            return 2;
        }
    };
    args.view.get_or_insert(default_view);
    match render(&args) {
        Ok(listing) => {
            for note in &listing.notes {
                eprintln!("note: {note}");
            }
            crate::output::emit_with_status(&listing.text, 0)
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// Load, resolve, walk, and render — the whole command, minus the stdout
/// boundary, so the listing is testable without a subprocess.
pub(crate) fn render(args: &DisArgs) -> Result<Listing, String> {
    let want = args.view.unwrap_or(ViewRequest::Auto);
    let (prog, region) = load_target(args, want, window_is_caller_bounded(args))?;
    listing_for(args, &prog, region)
}

/// Load the program and resolve the target. A window the caller `bounded` is
/// answerable without the program-wide discovery walk, so it is tried there
/// first and kept only if it is already the one the full inventory would give
/// ([`windowed_answer_is_final`]).
fn load_target(
    args: &DisArgs,
    want: ViewRequest,
    bounded: bool,
) -> Result<(ConsoleProgram, Region), String> {
    let options = mode_options_for_binary(args.mode.as_deref(), &args.binary, args.options.clone())?;
    resolve_from(args, want, bounded, |windowed| load_view(args, &options, windowed))
}

fn load_view(
    args: &DisArgs,
    options: &[(String, String)],
    windowed: bool,
) -> Result<ConsoleProgram, String> {
    let options = if windowed { windowed_options(options, &args.options) } else { options.to_vec() };
    let defaults = if args.raw_base.is_some() { DriverDefaults::RawView } else { DriverDefaults::Inventory };
    load_program(&load_args(args, options), defaults)
}

/// Apply the same discovery fallback to owned programs and cached batch views.
fn resolve_from<P: std::borrow::Borrow<ConsoleProgram>>(
    args: &DisArgs,
    want: ViewRequest,
    bounded: bool,
    mut load: impl FnMut(bool) -> Result<P, String>,
) -> Result<(P, Region), String> {
    if bounded && args.raw_base.is_none() {
        let prog = load(true)?;
        if let Ok(region) = resolve_region(prog.borrow(), args) {
            let section = section_flags_at(prog.borrow(), region.start);
            if region.memory.is_some() || windowed_answer_is_final(&region, section, want) {
                return Ok((prog, region));
            }
        }
    }
    let prog = load(false)?;
    let region = resolve_region(prog.borrow(), args)?;
    Ok((prog, region))
}

/// The load arguments this surface takes, with `options` already resolved.
fn load_args(args: &DisArgs, options: Vec<(String, String)>) -> Args {
    Args {
        binary: args.binary.clone(),
        json: args.json,
        names: None,
        addrs: Vec::new(),
        no_vars: true,
        max_fn_seconds: 0,
        options,
        func_decls: args.func_decls.clone(),
        assertions: Vec::new(),
        assert_strict: false,
        slice: args.slice.clone(),
        target: args.target.clone(),
        sleighpath: args.sleighpath.clone(),
        isa: args.isa,
        raw_image: args.raw_base.is_some(),
        base: args.raw_base,
        raw_regions: args.raw_regions.clone(),
        ..Args::serial()
    }
}

/// The read is bounded to the section containing its first byte. Among
/// non-overlapping code banks this is the last base not above that byte.
fn raw_file<'a>(args: &'a DisArgs, prog: &ConsoleProgram, start: u64) -> Option<(u64, &'a str)> {
    let primary = args.raw_base?;
    let code = prog.arch().manage().get_default_code_space()?;
    let extra = args.raw_regions.iter()
        .filter(|r| r.space == code.get_name())
        .map(|r| (r.base, r.path.as_str()));
    std::iter::once((primary, args.binary.as_str())).chain(extra)
        .filter_map(|(base, file)| Some((prog.input_address_offset(base).ok()?, file)))
        .filter(|&(base, _)| base <= start)
        .max_by_key(|&(base, _)| base)
}

/// Render the listing for an already-resolved target.
fn listing_for(args: &DisArgs, prog: &ConsoleProgram, region: Region) -> Result<Listing, String> {
    require_mapped(args, prog, &region)?;
    let (view, mut notes) = choose_view(prog, &region, args.view.unwrap_or(ViewRequest::Auto));
    let text = match view {
        View::Code => {
            let CodeWalk { rows, truncated, folded, skipped, anchored } =
                disasm::walk(prog, &region.window(), args.count, args.follow);
            if folded > 0 {
                notes.push(pool_note(folded));
            }
            if !anchored.is_empty() {
                notes.push(follow_note(&anchored, &region));
            }
            let overlapping = disasm::overlapping_rows(&rows);
            if !overlapping.is_empty() {
                notes.push(overlap_note(&overlapping, &region));
            }
            let reasons =
                [Skip::Straight, Skip::Unreached, Skip::Undecodable, Skip::PastWindow, Skip::PastBudget];
            for why in reasons {
                let addrs: Vec<u64> = skipped.iter().filter(|s| s.1 == why).map(|s| s.0).collect();
                if !addrs.is_empty() {
                    notes.push(skipped_note(&addrs, why, &region, args.count));
                }
            }
            let end = listed_end(&region, &rows);
            if cut_short_by_image(&region, args.count, rows.len(), end) {
                notes.push(image_bound_note(prog, &region));
            }
            if args.raw_base.is_none() {
                notes.extend(flow_end_note(prog, &region));
            }
            if args.json {
                let doc_notes = crate::funcdecl::json_notes(prog, &notes);
                format!("{}\n", dumps_indent2(&result_json(args, &region, &rows, truncated, &doc_notes)))
            } else {
                render_text(&region, &rows, truncated)
            }
        }
        View::Data => {
            let (rows, truncated) = walk_data(prog, &region, args.count);
            let end = rows.last().map_or(region.start, |r| r.addr + r.bytes.len() as u64);
            if let Some(space) = &region.memory {
                let unmet = region.end.is_none_or(|stop| end < stop)
                    && args.count.is_none_or(|n| rows.len() < n);
                if unmet && !truncated {
                    notes.push(data_bound_note(space, &region, end));
                }
            } else if cut_short_by_image(&region, args.count, rows.len(), end) {
                notes.push(image_bound_note(prog, &region));
            }
            let source = raw_file(args, prog, region.start);
            let (fixups, provenance) = if let Some((base, _)) = source {
                (
                    fixups::overlapping(None, prog, region.start, end),
                    provenance::raw(base, region.start, end),
                )
            } else if prog.is_intel_hex() {
                (fixups::overlapping(None, prog, region.start, end), provenance::intel_hex(region.start, end))
            } else if region.memory.is_some() || prog.code_unit_bytes() > 1 {
                (
                    fixups::overlapping(None, prog, region.start, end),
                    provenance::of(None, 0, &[], prog, region.start, end),
                )
            } else {
                let pref = kuna_analysis::loader::macho_fat::slice_pref(args.slice.as_deref(), args.target.as_deref());
                let (image, repairs) = crate::image::image_bytes_and_repairs(&args.binary, pref)
                    .map_or((None, Vec::new()), |(bytes, repairs)| (Some(bytes), repairs));
                let file = image.as_deref().and_then(|b| kuna_analysis::loadimage_object::parse_object(b).ok());
                let view = image.as_deref().zip(file.as_ref());
                let slice = if view.is_some() { crate::image::slice_offset(&args.binary, pref) } else { 0 };
                (
                    fixups::overlapping(view, prog, region.start, end),
                    provenance::of(view, slice, &repairs, prog, region.start, end),
                )
            };
            notes.extend(fixups.note());
            notes.extend(provenance.notes());
            if args.json {
                let doc_notes = crate::funcdecl::json_notes(prog, &notes);
                let file = source.filter(|_| !args.raw_regions.is_empty()).map(|(_, path)| path);
                let fields = envelope(args, &region, end, rows.len(), truncated, &doc_notes, "data");
                let doc = data_result_json(fields, &region, &rows, &fixups, &provenance, file);
                format!("{}\n", dumps_indent2(&doc))
            } else {
                render_data_text(&region, &rows, truncated)
            }
        }
    };
    Ok(Listing { text, notes })
}

/// Refuse a target the image holds no bytes for. A packed image is the common
/// way to hold an address that is real in the program and absent from the file,
/// so the failure names the move that fixes it rather than leaving the caller to
/// guess.
fn require_mapped(args: &DisArgs, prog: &ConsoleProgram, region: &Region) -> Result<(), String> {
    if let Some(space) = &region.memory {
        let at = Address::new(Rc::clone(space), region.start);
        if prog.read_bytes_at(&at, 1).is_none() {
            return Err(format!("no bytes mapped at {}:0x{:x} in {}", space.get_name(), region.address(region.start), args.binary));
        }
        return Ok(());
    }
    if prog.vma_bytes_mapped(region.start) {
        return Ok(());
    }
    if prog.is_intel_hex() {
        return Err(format!("no bytes mapped at flash word 0x{:x} in {}", region.address(region.start), args.binary));
    }
    let decimal = prog.decimal_address_hint(region.start).unwrap_or_default();
    if args.raw_base.is_some() {
        return Err(format!(
            "no bytes mapped at 0x{:x} in raw image {}{}",
            region.address(region.start),
            args.binary,
            decimal
        ));
    }
    Err(format!(
        "no bytes mapped at 0x{:x} in {}: no loaded segment covers it \
         (a packed image maps none of its original addresses -- `kuna unpack` first){}",
        region.address(region.start),
        args.binary,
        decimal
    ))
}

// --- the windowed load --------------------------------------------------------

/// The whole-image discovery passes a caller-bounded listing does not need.
///
/// These two are the gates of the analysis tier's deferred Listing build
/// (`kuna_analysis::passes::run_listing_consumers`); every other discovery pass a
/// `--mode` preset turns on — `funcstart_patterns`, `aif`, `ptrentry`,
/// `tailcallentry`, `poolentry` — is a consumer of that build and is inert once
/// they are off.
const WINDOW_SUPPRESSED: [&str; 2] = ["listing", "fast_funcdisc"];

/// Did the caller bound the listing themselves — `--count`, `--bytes`, or an
/// explicit `start-end` range?
///
/// A window the caller did not bound is the function extent the inventory
/// reports (`function_extent_at`), so there is nothing to answer without it.
fn window_is_caller_bounded(args: &DisArgs) -> bool {
    args.count.is_some() || args.bytes.is_some() || split_range(args.spec.trim()).is_some()
}

/// `options` with the whole-image discovery passes turned off, unless the caller
/// named one — then their word stands.
///
/// What turns them on here is the resolved `--mode` preset, and that preset is a
/// whole-binary *decompilation* policy: `auto` selects `fast` from 2 MiB up, and
/// the walk `fast` retains (`fast_funcdisc`) decodes every executable byte in the
/// image. On a 9.4 MB PE whose `.text` is 99.4% of the file that is 20 s of
/// recursive descent to print 40 instructions, and the listing itself reads
/// nothing the walk produces. `explicit` is the caller's own `--option` list,
/// before the preset was merged into it.
fn windowed_options(
    options: &[(String, String)],
    explicit: &[(String, String)],
) -> Vec<(String, String)> {
    let mut out = options.to_vec();
    for name in WINDOW_SUPPRESSED {
        if !explicit.iter().any(|(option, _)| option == name) {
            out.push((name.to_string(), "off".to_string()));
        }
    }
    out
}

/// Is the windowed load's answer already the one the full inventory would give?
///
/// The discovery walk reaches a caller-bounded listing through exactly two
/// values: the target's `name`, and `from_entry`, which forces the instruction
/// view. So the windowed answer stands when the program named the target from a
/// fact it already held, and when the view it picked does not turn on an entry
/// the walk might have found there. Everything else — a name only discovery
/// invents, a bare address in a data section — falls back and pays for the walk,
/// which is why the fallback is what keeps this from being the variant swap that
/// loses `kuna disassemble <generated name>` on a stripped image.
fn windowed_answer_is_final(region: &Region, section: Option<u32>, want: ViewRequest) -> bool {
    region.name.is_some()
        && (region.from_entry
            || decide_view(want, false, section) == decide_view(want, true, section))
}



// --- which view ---------------------------------------------------------------

/// (kuna) The loader `section_flags` bits of the section containing `vma`.
///
/// `None` when no section covers it — which includes every loader that publishes
/// no section table at all (the XML `<binaryimage>` corpus, a raw byte blob).
/// There the byte view can only be asked for, never inferred, which is the right
/// way round: an inference from missing evidence is a guess.
fn section_flags_at(prog: &ConsoleProgram, vma: u64) -> Option<u32> {
    prog.sections()
        .into_iter()
        .find(|(start, size, _)| vma >= *start && vma - start < *size)
        .map(|(_, _, flags)| flags)
}

/// Decide between the instruction listing and the hexdump, and say why when the
/// program — not the caller — made the choice.
///
/// `auto` believes the loader's own section classification and nothing else: a
/// section the format marks as data and not as code (`.rdata`, `__TEXT,__const`,
/// `.rodata`) holds bytes, so it is shown as bytes. A discovered function entry
/// is code whatever section it was linked into, and an address in a section that
/// carries `CODE` — or in no section the loader knows about — keeps the
/// instruction listing it has always had.
fn choose_view(prog: &ConsoleProgram, region: &Region, want: ViewRequest) -> (View, Vec<String>) {
    if region.memory.is_some() {
        return (View::Data, Vec::new());
    }
    let section = section_flags_at(prog, region.start);
    let view = decide_view(want, region.from_entry, section);
    let inferred = want == ViewRequest::Auto && view == View::Data;
    let notes = if inferred {
        vec![format!(
            "0x{:x} is in a non-executable data section, so these are bytes, not \
             instructions -- pass `--as code` to disassemble them anyway",
            region.address(region.start)
        )]
    } else {
        Vec::new()
    };
    (view, notes)
}

/// The decision itself, with the program's evidence already gathered: the
/// caller's demand wins outright, a discovered entry is code wherever it was
/// linked, and only a section the loader marks `DATA` without `CODE` flips the
/// view. A loader that published no section covering the address (`None`) is
/// silence, not evidence, and keeps the instruction listing.
fn decide_view(want: ViewRequest, from_entry: bool, section: Option<u32>) -> View {
    match want {
        ViewRequest::Code => View::Code,
        ViewRequest::Data => View::Data,
        ViewRequest::Auto if from_entry => View::Code,
        ViewRequest::Auto => match section {
            Some(flags) if flags & section_flags::DATA != 0 && flags & section_flags::CODE == 0 => {
                View::Data
            }
            _ => View::Code,
        },
    }
}

// --- the walk ----------------------------------------------------------------











/// Read the region's bytes forward from `region.start` into hexdump rows, until
/// the region's end, the row budget, the derived-length cap, or memory that will
/// not read.
///
/// A short read ends the listing rather than zero-filling it: the point of this
/// view is that every byte it shows is a byte the image really holds.
fn walk_data(prog: &ConsoleProgram, region: &Region, count: Option<usize>) -> (Vec<DataRow>, bool) {
    let cap = if region.derived { Some(DERIVED_ROW_CAP) } else { None };
    let stop = region.stop();
    let row_bytes = (HEXDUMP_ROW_BYTES as u64 / region.word_size).max(1) * region.word_size;
    let mut rows: Vec<DataRow> = Vec::new();
    let mut truncated = false;
    let mut addr = region.start;
    let mut raw: Vec<u8> = Vec::new();
    loop {
        if count.is_some_and(|n| rows.len() >= n) {
            break;
        }
        if stop.is_some_and(|end| addr >= end) {
            break;
        }
        if cap.is_some_and(|c| rows.len() >= c) {
            truncated = true;
            break;
        }
        let want = stop.map_or(row_bytes, |end| (end - addr).min(row_bytes)) as usize;
        let bytes = match &region.memory {
            Some(space) => disasm::read_mapped(prog, &Address::new(Rc::clone(space), addr), want as u64),
            None => {
                let got = read_upto(prog, addr, want, &mut raw);
                raw[..got].to_vec()
            }
        };
        let got = bytes.len();
        if got == 0 {
            break;
        }
        rows.push(DataRow { addr, bytes });
        addr = addr.saturating_add(got as u64);
        if got < want {
            break;
        }
    }
    (rows, truncated)
}


// --- target resolution -------------------------------------------------------

/// The address part of `SPACE:address` when SPACE is the default code space.
fn code_qualified<'a>(prog: &ConsoleProgram, spec: &'a str) -> Option<&'a str> {
    let (key, value) = spec.split_once(':')?;
    let manage = prog.arch().manage();
    let space = manage.get_space_by_name(key)?;
    manage.get_default_code_space().is_some_and(|code| Rc::ptr_eq(space, code)).then_some(value)
}

/// Every CODE address `name` selects, without choosing between them.
fn code_addresses(prog: &ConsoleProgram, name: &str) -> Vec<Address> {
    match prog.resolve_entry(&EntrySelector::Name(name.to_string())) {
        Ok(entry) => vec![entry.addr],
        Err(EntryLookupError::Ambiguous { candidates, .. }) => {
            candidates.into_iter().map(|entry| entry.addr).collect()
        }
        Err(_) => Vec::new(),
    }
}

/// Secondary memories have no code extent, instruction mode bit or
/// object-file segments. Bound the walk by the request and exact data reads.
/// `None` leaves the operand to the CODE lookup; a name in several places is
/// an error, except that only its CODE addresses count under `--as code`.
fn mapped_data_region(
    prog: &ConsoleProgram,
    args: &DisArgs,
    spec: &str,
    addressy: bool,
) -> Result<Option<Region>, String> {
    let (space, start, limit, name) = if let Some((key, value)) = spec.split_once(':') {
        let Some(space) = prog.arch().manage().get_space_by_name(key) else { return Ok(None) };
        if space.get_type() != kuna_base::space::spacetype::IPTR_PROCESSOR {
            return Ok(None);
        }
        let offset = |s: &str| {
            parse_addr(s)?.checked_mul(u64::from(space.get_word_size()))
                .ok_or_else(|| format!("address {s} overflows {key}"))
        };
        let (start, limit) = match split_range(value) {
            Some((lo, hi)) => (offset(lo)?, Some(offset(hi)?)),
            None => (offset(value)?, None),
        };
        if limit.is_some_and(|end| end <= start) {
            return Err(format!("empty range {spec:?}: the end must be above the start"));
        }
        (Rc::clone(space), start, limit, None)
    } else if !addressy {
        let code = code_addresses(prog, spec);
        let code_only = args.view == Some(ViewRequest::Code) && !code.is_empty();
        let data: &[Address] = if code_only { &[] } else { prog.mapped_data_addresses(spec) };
        match (code.as_slice(), data) {
            ([] | [_], []) => return Ok(None),
            ([], [at]) => (
                Rc::clone(at.get_space().expect("mapped address")),
                at.get_offset(),
                None,
                Some(spec.to_string()),
            ),
            _ => {
                let places: Vec<String> = code
                    .iter()
                    .chain(data)
                    .map(|at| {
                        let space = at.get_space().expect("mapped address").get_name();
                        format!("{space}:0x{:x}", prog.output_address_offset(at))
                    })
                    .collect();
                return Err(format!("ambiguous name {spec:?}; specify {}", places.join(" or ")));
            }
        }
    } else {
        return Ok(None);
    };
    if args.view == Some(ViewRequest::Code) {
        return Err(format!("{} is not executable memory", space.get_name()));
    }
    let derived = limit.is_none() && args.count.is_none() && args.bytes.is_none();
    let end = match (limit, args.bytes.map(|n| start.saturating_add(n))) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b).or_else(|| derived.then(|| start.saturating_add(DEFAULT_WINDOW_BYTES))),
    };
    Ok(Some(Region {
        start,
        end,
        name,
        derived,
        from_entry: false,
        mapped_end: None,
        word_size: u64::from(space.get_word_size()),
        memory: Some(space),
    }))
}

/// Resolve the target operand into a start, a stop, and a display name.
///
/// A `0x`-prefixed operand (or any operand under `--addr`) is an address; a
/// `start-end` / `start..end` pair is an explicit range. Anything else is looked
/// up as a symbol FIRST — a function really can be called `abc`, and reading
/// that as `0xabc` would list somewhere nobody asked about — and only falls back
/// to a bare-hex reading when no symbol carries the name (the rule
/// [`crate::xrefs`] resolves targets by).
///
/// The stop is the tightest bound given: an explicit range end and `--bytes`
/// clip each other, `--count` alone leaves no byte stop at all, and with none of
/// them the stop is derived — the function's inventory extent, or
/// [`DEFAULT_WINDOW_BYTES`] for an address no CODE-section function owns.
fn resolve_region(prog: &ConsoleProgram, args: &DisArgs) -> Result<Region, String> {
    let mut spec = args.spec.trim();
    if let Some((name, rest)) = spec.split_once(':').filter(|_| prog.is_intel_hex()) {
        let range = split_range(rest);
        let start = parse_addr(range.map_or(rest, |(lo, _)| lo))?;
        let at = prog.input_memory_address(name, start)?;
        let space = at.get_space().unwrap();
        if !prog.arch().manage().get_default_code_space().is_some_and(|code| Rc::ptr_eq(code, space)) {
            if args.view != Some(ViewRequest::Data) {
                return Err(format!("{name} is not the code space; use `kuna read`"));
            }
            let word_size = u64::from(space.get_word_size());
            let start = at.get_offset();
            let mut end = args.bytes.map(|n| start.saturating_add(n));
            if let Some((_, hi)) = range {
                let stop = parse_addr(hi)?.checked_mul(word_size).ok_or("range end overflows")?;
                if stop <= start {
                    return Err(format!("empty range {spec:?}: the end must be above the start"));
                }
                end = Some(end.map_or(stop, |e| e.min(stop)));
            }
            let derived = end.is_none() && args.count.is_none();
            if derived {
                end = Some(start.saturating_add(DEFAULT_WINDOW_BYTES));
            }
            return Ok(Region {
                start, end, name: None, derived, from_entry: false, mapped_end: None,
                memory: Some(Rc::clone(space)), word_size,
            });
        }
        spec = rest;
    }
    let addressy = args.by_address || looks_like_addr(spec);
    let raw = args.raw_base.is_some();
    let input_offset = |value| prog.input_address_offset(value).map_err(|e| e.explain().to_string());
    let word_size = prog.code_unit_bytes();

    let (spec, addressy) = if raw || word_size == 1 {
        (spec, addressy)
    } else if let Some(address) = code_qualified(prog, spec) {
        (address, true)
    } else if let Some(region) = mapped_data_region(prog, args, spec, addressy)? {
        return Ok(region);
    } else {
        (spec, addressy)
    };

    if let Some((lo, hi)) = split_range(spec) {
        let (start, end) = (input_offset(parse_addr(lo)?)?, input_offset(parse_addr(hi)?)?);
        if end <= start {
            return Err(format!("empty range {spec:?}: the end must be above the start"));
        }
        // Both bound the walk, so the tighter one wins — the same "first limit
        // reached" rule `--count` follows.
        let end = args.bytes.map_or(end, |n| end.min(start.saturating_add(n)));
        return Ok(bound_to_image(
            prog,
            Region {
                start,
                end: Some(end),
                name: if raw { None } else { name_at(prog, start) },
                derived: false,
                from_entry: false,
                mapped_end: None,
                memory: None,
                word_size,
            },
            raw,
        ));
    }

    let (start, name, from_entry) = if raw {
        let addr = parse_addr(spec)?;
        let start = if args.view == Some(ViewRequest::Data) {
            input_offset(addr)?
        } else {
            if prog.is_arm32() && addr & 1 != 0 && args.isa == Some(kuna_console::engine::ArmIsa::Arm) {
                return Err("an odd ARM code pointer requests Thumb, conflicting with --isa arm".into());
            }
            prog.input_code_offset(addr).map_err(|e| e.explain().to_string())?
        };
        (start, None, false)
    } else if addressy {
        let addr = input_offset(parse_addr(spec)?)?;
        // An ARM caller legitimately holds an odd `entry|1` Thumb address; the
        // inventory folds the mode bit, so resolve through it when it knows the
        // entry and list where the instructions actually are.
        match prog.find_entry_at(addr) {
            Some(e) => (e.addr.get_offset(), Some(e.name), true),
            None => (addr, name_at(prog, addr), false),
        }
    } else if let Some(e) = prog.find_entry_by_name(spec) {
        (e.addr.get_offset(), Some(e.name), true)
    } else if let Some(a) = prog.lookup_symbol(spec) {
        let addr = a.get_offset();
        (addr, name_at(prog, addr).or_else(|| Some(spec.to_string())), false)
    } else if let Some((n, addr, _)) =
        prog.global_data_symbols().into_iter().find(|(n, _, _)| n == spec)
    {
        (addr, Some(n), false)
    } else if let Some(addr) = prog.lookup_data_alias(spec) {
        (addr, Some(spec.to_string()), false)
    } else if let Ok(addr) = u64::from_str_radix(spec, 16) {
        let addr = input_offset(addr)?;
        (addr, name_at(prog, addr), false)
    } else {
        return Err(format!(
            "no symbol named {spec:?} in {} (and it is not an address; pass --addr \
             for a bare hex address, or `kuna unpack` if the image is packed)",
            args.binary
        ));
    };

    let region = match (args.bytes, args.count) {
        (Some(n), _) => Region {
            start,
            end: Some(start.saturating_add(n)),
            name,
            derived: false,
            from_entry,
            mapped_end: None,
            memory: None,
            word_size,
        },
        (None, Some(_)) => {
            Region { start, end: None, name, derived: false, from_entry, mapped_end: None, memory: None, word_size }
        }
        (None, None) => {
            let extent = if raw { 0 } else { prog.function_extent_at(start) };
            let span = if extent > 0 { extent } else { DEFAULT_WINDOW_BYTES };
            Region {
                start,
                end: Some(start.saturating_add(span)),
                name,
                derived: true,
                from_entry,
                mapped_end: None,
                memory: None,
                word_size,
            }
        }
    };
    Ok(bound_to_image(prog, region, raw))
}

/// (kuna, `disassembly-fabricates-zero-byte`) Record the end of mapped memory
/// on a resolved region, so no walk over it can list a byte the image does not
/// hold ([`mapped_end`]).
fn bound_to_image(prog: &ConsoleProgram, region: Region, raw: bool) -> Region {
    let mapped_end = mapped_end(prog, region.start, raw);
    Region { mapped_end, ..region }
}

/// (kuna) The end of the mapped memory a walk from `start` may read: on a raw
/// image the section that holds `start`, and otherwise the run of mapped
/// segments that holds it ([`mapped_run_end`]). `None` where nothing mapped
/// holds `start`.
pub(crate) fn mapped_end(prog: &ConsoleProgram, start: u64, raw: bool) -> Option<u64> {
    if raw {
        // Each raw dump is one section, even for adjacent banks.
        prog.sections().into_iter().find_map(|(section, size, _)| {
            (start >= section && start - section < size).then_some(section + size)
        })
    } else {
        mapped_run_end(prog, start).map(|(end, _)| end)
    }
}

/// Did the walk stop at the end of mapped memory with the caller's own request
/// still unmet? Only then is the image the reason, and only then does saying so
/// tell the caller something they could not read off the answer.
fn cut_short_by_image(region: &Region, count: Option<usize>, listed: usize, end: u64) -> bool {
    region.reaches_past_image()
        && region.mapped_end == Some(end)
        && count.is_none_or(|n| listed < n)
}

/// Say that the image, not the ask, is what ended the listing — the fact an
/// agent cannot infer from a short answer, and the one that says `--count` will
/// not buy more.
fn image_bound_note(prog: &ConsoleProgram, region: &Region) -> String {
    let mapped_end = region.end_address(region.mapped_end.unwrap_or(region.start));
    let next = mapped_run_end(prog, region.start).and_then(|(_, next)| next);
    let resume = match next {
        Some(addr) => format!(", and the next mapped address is {:#x}", region.address(addr)),
        None => String::new(),
    };
    format!(
        "the listing stops at 0x{mapped_end:x}, where the segment holding \
         0x{:x} ends -- the bytes above it are not in the image{resume}",
        region.address(region.start)
    )
}

/// [`image_bound_note`] for a secondary memory, which has no segment map: the
/// exact reads themselves found the end.
fn data_bound_note(space: &AddrSpace, region: &Region, end: u64) -> String {
    let name = space.get_name();
    format!(
        "the listing stops at {name}:0x{:x}, where the mapped memory holding {name}:0x{:x} ends \
         -- the words above it are not in the image",
        region.end_address(end),
        region.address(region.start)
    )
}

/// (kuna #1288) Say that the function's flow, not the next entry, ended a
/// listing whose length came from the extent, and name the range that lists
/// the bytes it left out (`ConsoleProgram::extent_cut_by_flow`). A listing
/// from inside a function names the function.
fn flow_end_note(prog: &ConsoleProgram, region: &Region) -> Option<String> {
    if !region.derived {
        return None;
    }
    let (extent, clip) = prog.extent_cut_by_flow(region.start)?;
    if extent == 0 || region.end != Some(region.start.saturating_add(extent)) {
        return None;
    }
    let end = region.end_address(region.start + extent);
    let stop = region.end_address(region.start + clip);
    let subject = match prog.entries_containing(&[region.start]).pop().flatten() {
        Some(owner) => format!("0x{:x} is in {}, which", region.address(region.start), owner.name),
        None => region.name.clone().unwrap_or_else(|| format!("0x{:x}", region.address(region.start))),
    };
    Some(format!(
        "{subject} ends at 0x{end:x}, after the last instruction its flow reaches; its flow reaches \
         none of the {} bytes from there to 0x{stop:x} (the range 0x{end:x}-0x{stop:x} lists them)",
        clip - extent
    ))
}

/// Split an explicit `start-end` / `start..end` range operand.
///
/// Both halves must read as addresses, and a single `-` additionally needs a
/// `0x`-prefixed left half, so a symbol that happens to contain a dash stays a
/// symbol and reaches the lookup below.
fn split_range(spec: &str) -> Option<(&str, &str)> {
    let both_parse =
        |lo: &str, hi: &str| parse_addr(lo).is_ok() && parse_addr(hi).is_ok();
    if let Some((lo, hi)) = spec.split_once("..") {
        return both_parse(lo, hi).then_some((lo, hi));
    }
    let (lo, hi) = spec.split_once('-')?;
    (looks_like_addr(lo) && both_parse(lo, hi)).then_some((lo, hi))
}

pub(crate) fn parse_addr(token: &str) -> Result<u64, String> {
    let t = token.trim();
    let body = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    u64::from_str_radix(body, 16).map_err(|_| format!("invalid address {token:?}"))
}

/// The program's best name for `vma`: the canonical function entry there, then a
/// function symbol, then a named global. `None` when nothing names it.
fn name_at(prog: &ConsoleProgram, vma: u64) -> Option<String> {
    prog.find_entry_at(vma)
        .map(|e| e.name)
        .or_else(|| prog.function_named_at(vma))
        .or_else(|| {
            prog.global_data_symbols()
                .into_iter()
                .find(|(_, addr, _)| *addr == vma)
                .map(|(name, _, _)| name)
        })
}

// --- rendering ---------------------------------------------------------------

/// Build the `disassemble --json` document.
///
/// `end` is one past the last instruction actually listed, not the requested
/// stop, so a caller resuming a truncated listing has its next start in hand.
fn result_json(
    args: &DisArgs,
    region: &Region,
    rows: &[Row],
    truncated: bool,
    notes: &[String],
) -> Json {
    let end = listed_end(region, rows);
    let instructions = Json::Array(
        rows.iter()
            .map(|r| {
                let address = region.address(r.addr);
                Json::Object(vec![
                    ("address".into(), Json::Number(address.to_string())),
                    ("address_hex".into(), Json::Str(format!("0x{address:x}"))),
                    ("size".into(), Json::Number(r.size.to_string())),
                    ("bytes".into(), Json::Str(r.hex())),
                    ("mnemonic".into(), Json::Str(r.mnemonic.clone())),
                    ("operands".into(), Json::Str(r.operands.clone())),
                    ("text".into(), Json::Str(r.text())),
                ])
            })
            .collect(),
    );
    let mut doc = envelope(args, region, end, rows.len(), truncated, notes, "code");
    doc.push(("instructions".into(), instructions));
    Json::Object(doc)
}

/// Build the `--as data` (`kuna read`) document: the same envelope, then the
/// span's bytes as one contiguous hex string plus the hexdump rows.
///
/// `hex` is the whole span in one piece on purpose — an agent comparing kuna's
/// answer with `xxd` or pasting a table into a decoder wants one token, not a
/// re-join of N rows.
fn data_result_json(
    mut doc: Vec<(String, Json)>,
    region: &Region,
    rows: &[DataRow],
    fixups: &fixups::Fixups,
    provenance: &provenance::Provenance,
    file: Option<&str>,
) -> Json {
    let mut hex = String::new();
    for r in rows {
        hex.push_str(&r.hex());
    }
    let listed = Json::Array(
        rows.iter()
            .map(|r| {
                let address = region.address(r.addr);
                Json::Object(vec![
                    ("address".into(), Json::Number(address.to_string())),
                    ("address_hex".into(), Json::Str(format!("0x{address:x}"))),
                    ("size".into(), Json::Number(r.bytes.len().to_string())),
                    ("bytes".into(), Json::Str(r.hex())),
                    ("ascii".into(), Json::Str(r.ascii())),
                ])
            })
            .collect(),
    );
    if let Some(space) = &region.memory {
        doc.push(("space".into(), Json::Str(space.get_name().into())));
    }
    doc.push(("hex".into(), Json::Str(hex)));
    doc.push(("rows".into(), listed));
    doc.extend(fixups.json_fields());
    if let Some(path) = file {
        doc.push(("source_file".into(), Json::Str(path.into())));
    }
    doc.extend(provenance.json_fields(region));
    Json::Object(doc)
}

/// The keys both views share, in one order, so a consumer reads `start`/`end`/
/// `count`/`bytes` the same way whichever view answered. `kind` says which one
/// did; `count` is the number of listed entries (instructions, or hexdump rows).
fn envelope(
    args: &DisArgs,
    region: &Region,
    end: u64,
    count: usize,
    truncated: bool,
    notes: &[String],
    kind: &str,
) -> Vec<(String, Json)> {
    let start_address = region.address(region.start);
    let end_address = region.end_address(end);
    vec![
        ("binary".into(), Json::Str(args.binary.clone())),
        ("kind".into(), Json::Str(kind.to_string())),
        ("target".into(), target_json(region)),
        ("start".into(), Json::Number(start_address.to_string())),
        ("start_hex".into(), Json::Str(format!("0x{start_address:x}"))),
        ("end".into(), Json::Number(end_address.to_string())),
        ("end_hex".into(), Json::Str(format!("0x{end_address:x}"))),
        ("count".into(), Json::Number(count.to_string())),
        ("bytes".into(), Json::Number((end - region.start).to_string())),
        ("truncated".into(), Json::Bool(truncated)),
        ("notes".into(), Json::Array(notes.iter().cloned().map(Json::Str).collect())),
    ]
}

/// What the program calls the start: its `name` (or null) and its address.
fn target_json(region: &Region) -> Json {
    let address = region.address(region.start);
    let mut fields = vec![
        ("name".into(), region.name.clone().map(Json::Str).unwrap_or(Json::Null)),
        ("address".into(), Json::Number(address.to_string())),
        ("address_hex".into(), Json::Str(format!("0x{address:x}"))),
    ];
    if let Some(space) = &region.memory {
        fields.push(("space".into(), Json::Str(space.get_name().to_string())));
    }
    Json::Object(fields)
}

/// The human surface: a `#` header naming what was listed, then one column-aligned
/// row per instruction — address, raw bytes, text. The columns are padded, not
/// tab-separated, because a disassembly listing is read down its mnemonics; the
/// instruction text itself still carries exactly one space, so `grep 'CALL 0x'`
/// matches here and in `--json` alike.
fn render_text(region: &Region, rows: &[Row], truncated: bool) -> String {
    use std::fmt::Write as _;
    let end = listed_end(region, rows);
    let mut out = String::new();
    let label = label(region);
    let plural = if rows.len() == 1 { "instruction" } else { "instructions" };
    let _ = writeln!(
        out,
        "# {} {plural} at {label} (0x{:x}..0x{:x}, {} bytes){}",
        rows.len(),
        region.address(region.start),
        region.end_address(end),
        end - region.start,
        if truncated {
            " [truncated: --count N, --bytes N or a 0xstart-0xend range lists more]"
        } else {
            ""
        }
    );
    for r in rows {
        let address = region.address(r.addr);
        let line = format!("{:<13} {:<22}{}", format!("0x{address:x}"), r.hex(), r.text());
        let _ = writeln!(out, "{}", line.trim_end());
    }
    out
}

/// The human byte surface: `xxd -g1` with kuna's own address column — a `#`
/// header naming the span, then address, sixteen space-separated bytes, and the
/// printable-ASCII gutter. Space-separated because a 32-character run of hex is
/// not readable; `--json` carries the contiguous spelling for the machine.
fn render_data_text(region: &Region, rows: &[DataRow], truncated: bool) -> String {
    use std::fmt::Write as _;
    let end = rows.last().map_or(region.start, |r| r.addr + r.bytes.len() as u64);
    let mut out = String::new();
    let plural = if end - region.start == 1 { "byte" } else { "bytes" };
    let _ = writeln!(
        out,
        "# {} {plural} at {} (0x{:x}..0x{:x}){}",
        end - region.start,
        label(region),
        region.address(region.start),
        region.end_address(end),
        if truncated { " [truncated: --bytes N or a 0xstart-0xend range reads more]" } else { "" }
    );
    for r in rows {
        let _ = writeln!(
            out,
            "{:<14}{:<49}|{}|",
            format!("0x{:x}", region.address(r.addr)),
            r.grouped(),
            r.ascii()
        );
    }
    out
}

/// The instruction listing for one function body, `<vma>  <MNEMONIC operands>`
/// per line — the compact spelling `kuna decompile-graph` carries per function,
/// with no header and no byte column.
///
/// Walked by [`kuna_console::disasm::walk`], so it is the same decode this command lists and an
/// undecodable byte inside the body is a `.byte 0x..` row rather than the end of
/// the listing. `None` only when the extent is empty or nothing decoded.
pub(crate) fn function_listing(prog: &ConsoleProgram, start: u64, end: u64) -> Option<String> {
    use std::fmt::Write as _;
    if end <= start {
        return None;
    }
    let region = bound_to_image(
        prog,
        Region { start, end: Some(end), name: None, derived: false, from_entry: true, mapped_end: None, memory: None, word_size: prog.code_unit_bytes() },
        false,
    );
    let CodeWalk { rows, .. } = disasm::walk(prog, &region.window(), None, false);
    if rows.is_empty() {
        return None;
    }
    let mut out = String::new();
    for r in &rows {
        let _ = writeln!(out, "{:08x}  {}", region.address(r.addr), r.text());
    }
    Some(out.trim_end().to_string())
}

/// Why a row in this listing is a data word and not the instruction its bytes
/// spell — the one fact an agent reading a `.word` row cannot infer, and the
/// move that decodes it anyway.
fn pool_note(folded: usize) -> String {
    let tail = "-- disassemble such an address on its own to decode it anyway";
    if folded == 1 {
        format!(
            "one word in this range is read as a constant by the range's own instructions \
             (a literal pool), so it is listed as data rather than decoded {tail}"
        )
    } else {
        format!(
            "{folded} words in this range are read as constants by the range's own \
             instructions (a literal pool), so they are listed as data rather than decoded \
             {tail}"
        )
    }
}

/// One past the furthest byte the listing covers — `end` in the header and the
/// JSON. Under `--follow` rows can overlap, so that is not always the last row's
/// own end.
fn listed_end(region: &Region, rows: &[Row]) -> u64 {
    disasm::listed_end(rows).unwrap_or(region.start)
}

/// Up to [`SKIPPED_NOTE_ADDRS`] addresses spelled out, the rest counted.
fn spelled(addrs: &[u64], region: &Region) -> String {
    let shown: Vec<String> = addrs.iter().take(SKIPPED_NOTE_ADDRS)
        .map(|&addr| format!("0x{:x}", region.address(addr))).collect();
    match addrs.len() - shown.len() {
        0 => shown.join(", "),
        n => format!("{} and {n} more", shown.join(", ")),
    }
}

/// (kuna, `linear-disassembly-silently-skips`) Say that no row starts at an
/// address this range's own branches name, and why — the one fact an agent
/// reading a listing cannot infer, because a decode that is a byte out of phase
/// is spelled exactly like one that is not.
///
/// For the straight line it is not a missing row that matters. The instruction
/// covering the target, and every row after it until the decode
/// re-synchronizes, are a reading of bytes the program never executes that way:
/// on the witness the listing prints a `CALL` and a `JMP` to an address outside
/// the image, neither of which is in the bytes. So that note leads with what is
/// wrong with the rows that ARE there, and names the move that fixes them.
///
/// Under `--follow` whatever is left has a reason of its own ([`Skip`]), and
/// each reason has a different move, so each gets its own note: re-running the
/// same command fixes none of them.
fn skipped_note(skipped: &[u64], why: Skip, region: &Region, count: Option<usize>) -> String {
    let list = spelled(skipped, region);
    let (what, subject) = match skipped.len() {
        1 => ("an address".to_string(), "it"),
        n => (format!("{n} addresses"), "them"),
    };
    let lead = format!("no row starts at {what} this range's own branches name -- {list} --");
    match why {
        Skip::Straight => format!(
            "the decode ran across {what} this range's own branches name -- {list} -- so no \
             row starts at {subject}; the instruction printed over each one, and the rows after \
             it until the decode re-synchronizes, spell bytes the program never executes that \
             way -- re-run with --follow to decode from those addresses too"
        ),
        Skip::Unreached => format!(
            "{lead} because only bytes no flow from 0x{:x} reaches branch there, and --follow \
             lists those bytes straight-line rather than decoding from what they name -- \
             disassemble from one of them on its own to decode from it",
            region.address(region.start)
        ),
        Skip::Undecodable => format!(
            "{lead} because flow reaches {subject} and the bytes there do not decode as an \
             instruction inside mapped memory, so --follow could not start a row there"
        ),
        Skip::PastWindow => format!(
            "{lead} because the window ends at 0x{:x} and {} not below it: the instruction \
             straddling that end is listed whole, but --follow decodes only from addresses inside \
             the window -- widen --bytes or the range to include {subject}",
            region.end_address(region.stop().unwrap_or(region.start)),
            if skipped.len() == 1 { "it is" } else { "they are" },
        ),
        Skip::PastBudget => {
            let (budget, fix) = match count {
                Some(n) => {
                    (format!("the --count {n} budget"), format!("raise --count to include {subject}"))
                }
                None => (
                    format!("the {DERIVED_INSTRUCTION_CAP}-instruction cap"),
                    "--count N, --bytes N or a 0xstart-0xend range lists more".to_string(),
                ),
            };
            format!(
                "{lead} because {budget} ran out before the listing reached a row there -- {fix}"
            )
        }
    }
}

/// (kuna, `linear-disassembly-silently-skips`) Say which addresses `--follow`
/// re-anchored, so a caller comparing two runs of the same range knows which
/// rows moved and why.
fn follow_note(anchored: &[u64], region: &Region) -> String {
    let n = match anchored.len() {
        1 => "one address".to_string(),
        n => format!("{n} addresses"),
    };
    format!(
        "--follow decoded from {n} the straight line would have walked over -- {} --; bytes \
         no flow reaches are still listed, straight-line, in between",
        spelled(anchored, region)
    )
}

/// Say that some rows start inside another: under `--follow` two reachable
/// paths can read the same bytes as different instructions, both readings are
/// listed, and a consumer that assumes the rows tile the span would misread it.
fn overlap_note(overlapping: &[u64], region: &Region) -> String {
    let n = match overlapping.len() {
        1 => "one row starts".to_string(),
        n => format!("{n} rows start"),
    };
    format!(
        "{n} inside another listed row -- {} -- where two reachable paths read the same bytes \
         as different instructions; --follow lists both readings, so these rows overlap rather \
         than tile",
        spelled(overlapping, region)
    )
}

/// What to call the start address in a header: its name and address when the
/// program has a name for it, the bare address otherwise.
fn label(region: &Region) -> String {
    let start = region.address(region.start);
    if let Some(space) = &region.memory {
        let at = format!("{}:0x{start:x}", space.get_name());
        return match &region.name {
            Some(name) => format!("{name} @ {at}"),
            None => at,
        };
    }
    match &region.name {
        Some(name) => format!("{name} @ 0x{start:x}"),
        None => format!("0x{start:x}"),
    }
}

// --- argument parsing --------------------------------------------------------

pub(crate) fn parse_args(argv: &[String]) -> Result<DisArgs, String> {
    parse_args_for(argv, "disassemble")
}

fn require_raw_operand(spec: &str) -> Result<(), String> {
    if split_range(spec.trim()).is_none() {
        parse_addr(spec).map_err(|e| format!("--raw-image requires a numeric address or range: {e}"))?;
    }
    Ok(())
}

fn take_contract(
    argv: &[String],
    i: &mut usize,
    noreturn: &mut BTreeMap<u64, u64>,
) -> Result<(), String> {
    let mut address = || {
        let value = take(argv, i, "--noreturn")?;
        value.strip_prefix("0x").or_else(|| value.strip_prefix("0X"))
            .filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|digits| u64::from_str_radix(digits, 16).ok())
            .ok_or_else(|| format!("--noreturn expects 0xSITE 0xTARGET, got {value:?}"))
    };
    let (site, target) = (address()?, address()?);
    if noreturn.insert(site, target).is_some() {
        return Err(format!("duplicate --noreturn site 0x{site:x}"));
    }
    Ok(())
}

/// [`parse_args`] for another command sharing this command line, which the
/// missing-operand errors name.
pub(crate) fn parse_args_for(argv: &[String], command: &str) -> Result<DisArgs, String> {
    parse_options(argv, command, false)
}

/// A batch supplies the binary and shared options here, then one operand per walk.
fn parse_options(argv: &[String], command: &str, batch: bool) -> Result<DisArgs, String> {
    let mut positional: Vec<String> = Vec::new();
    let mut by_address = false;
    let mut view: Option<ViewRequest> = None;
    let mut count: Option<usize> = None;
    let mut bytes: Option<u64> = None;
    let mut follow = false;
    let mut noreturn = BTreeMap::new();
    let mut json = false;
    let mut options: Vec<(String, String)> = Vec::new();
    let mut func_decls: Vec<crate::funcdecl::FuncDecl> = Vec::new();
    let mut mode: Option<String> = None;
    let mut slice: Option<String> = None;
    let mut target: Option<String> = None;
    let mut sleighpath: Option<String> = None;
    let mut isa = None;
    let mut raw_image = false;
    let mut raw_base = None;
    let mut raw_regions = Vec::new();

    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        match a {
            "--addr" => by_address = true,
            "--as" => view = Some(parse_view(&take(argv, &mut i, "--as")?)?),
            "--json" => json = true,
            "--follow" => follow = true,
            "--noreturn" if command == "raw-pcode" => {
                take_contract(argv, &mut i, &mut noreturn)?;
            }
            "--count" => count = Some(parse_positive(&take(argv, &mut i, a)?, a)? as usize),
            "--bytes" => bytes = Some(parse_positive(&take(argv, &mut i, a)?, a)?),
            "--option" => options.push(crate::args::take_option(argv, &mut i)?),
            "--mode" => mode = Some(take(argv, &mut i, "--mode")?),
            "--define-function" => {
                let v = take(argv, &mut i, "--define-function")?;
                func_decls.extend(crate::funcdecl::parse_flag(&v)?);
            }
            "--isa" => isa = kuna_console::engine::ArmIsa::parse(&take(argv, &mut i, "--isa")?)?,
            "--slice" => slice = Some(take(argv, &mut i, "--slice")?),
            "--target" => target = Some(take(argv, &mut i, "--target")?),
            "--raw-image" => raw_image = true,
            "--raw-region" => raw_regions.push(RawRegion::parse(&take(argv, &mut i, "--raw-region")?)?),
            "--base" => {
                raw_base = Some(parse_addr(&take(argv, &mut i, "--base")?)
                    .map_err(|e| format!("--base: {e}"))?);
            }
            "--sleighpath" => sleighpath = Some(take(argv, &mut i, "--sleighpath")?),
            "-h" | "--help" => {
                usage();
                std::process::exit(0);
            }
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ => positional.push(a.to_string()),
        }
        i += 1;
    }

    if !noreturn.is_empty() && !follow {
        return Err("--noreturn requires raw-pcode --follow".into());
    }
    if positional.len() > 2 {
        return Err(format!("unexpected argument {:?}", positional[2]));
    }
    let mut it = positional.into_iter();
    let binary = it.next().ok_or_else(|| format!("{command} requires <binary>"))?;
    let spec = if batch {
        if it.next().is_some() || count.is_some() || bytes.is_some() || by_address || !noreturn.is_empty() {
            return Err("put each entry, --count, --bytes, --addr and --noreturn after --walk".into());
        }
        String::new()
    } else {
        it.next().ok_or_else(|| format!("{command} requires <name|0xaddr|0xstart-0xend>"))?
    };
    if raw_image {
        if target.as_deref().is_none_or(|value| value.trim().is_empty()) {
            return Err("--raw-image requires --target <SLEIGH-language-id>".into());
        }
        if raw_base.is_none() {
            return Err("--raw-image requires --base <address>".into());
        }
        if slice.is_some() {
            return Err("--slice does not apply to --raw-image input".into());
        }
        if !batch {
            require_raw_operand(&spec)?;
        }
    } else if !raw_regions.is_empty() {
        return Err("--raw-region requires --raw-image".into());
    } else if raw_base.is_some() {
        return Err("--base requires --raw-image".into());
    }
    Ok(DisArgs {
        binary,
        spec,
        by_address,
        view,
        count,
        bytes,
        follow,
        noreturn,
        json,
        options,
        func_decls,
        mode,
        slice,
        target,
        sleighpath,
        isa,
        raw_base,
        raw_regions,
    })
}

fn parse_view(value: &str) -> Result<ViewRequest, String> {
    match value {
        "auto" => Ok(ViewRequest::Auto),
        "code" => Ok(ViewRequest::Code),
        "data" => Ok(ViewRequest::Data),
        other => Err(format!("--as takes code|data|auto, got {other:?}")),
    }
}

fn parse_positive(value: &str, flag: &str) -> Result<u64, String> {
    match value.parse::<u64>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(format!("{flag} takes a positive integer, got {value:?}")),
    }
}

fn usage() {
    eprintln!(
        "usage: kuna disassemble|read <binary> <name|0xaddr|0xstart-0xend> [--addr] \\\n\
         \x20                    [--as code|data|auto] [--count N] [--bytes N] [--follow] [--json] \\\n\
         \x20                    [--mode auto|reliable|aggressive|fast] \\\n\
         \x20                    [--define-function S[-E][=N]|@FILE].. \\\n\
         \x20                    [--option N V].. [--isa auto|arm|thumb] [--slice ARCH] [--target T] [--sleighpath D] \\\n\
         \x20                    [--raw-image --target T --base ADDRESS] [--raw-region SPACE:BASE:MODE:FILE]...\n\
         \n\
         The target is a function name, an address (--addr for a bare hex one), or an\n\
         explicit range (0x1000-0x1040 / 0x1000..0x1040) for bytes no function owns.\n\
         A named function lists its whole extent; a raw address lists 64 bytes unless\n\
         --count / --bytes / a range says otherwise.\n\
         --raw-image takes a numeric address or range in the target's CODE units;\n\
         --bytes and instruction sizes are still bytes. --slice is for objects only.\n\
         \n\
         --as picks the view. `code` decodes instructions, `data` prints a hexdump,\n\
         and `auto` (the default for `disassemble`) reads bytes when the address is\n\
         in a non-executable data section. `kuna read` is the same command with\n\
         `--as data` as its default.\n\
         \n\
         --define-function <start[-end][=name] | @file> (repeatable) declares a\n\
         boundary first, so a name the image never carried becomes a valid target.\n\
         \n\
         --follow decodes from every address the range's own reachable branches name,\n\
         not just from its start, so a jump over a decoy byte cannot pull the rest of\n\
         the listing out of phase. Where two reachable paths read the same bytes as\n\
         different instructions both rows are listed, so rows can overlap. Bytes no\n\
         flow reaches are still listed in between. Without it, such an address is\n\
         reported in notes rather than decoded; with it, a target still without a row\n\
         is reported with the reason.\n\
         \n\
         --json emits {{binary,kind,target,start,end,count,bytes,truncated,notes}} plus\n\
         instructions:[{{address,address_hex,size,bytes,mnemonic,operands,text}}] in the\n\
         code view, or hex + rows:[{{address,address_hex,size,bytes,ascii}}] in the data\n\
         view; without it, a header line and one row per instruction or 16 bytes.\n\
         \n\
         The data view lists the load image's bytes. Each load-time fixup slot they\n\
         overlap is in fixups:[{{address,size,kind,symbol,target,file_bytes,image_bytes,\n\
         returned}}]: returned is `file`, `applied` (the loader's value) or `placeholder`\n\
         (a bind's zero), and fixups_coverage names the metadata it came from, or is\n\
         `partial` (with fixups_reason) when some of that metadata could not be read.\n\
         provenance:[{{start,end,size,source,file_offset,segment,overlaps}}] cuts the\n\
         span where its bytes' source changes: `file`, `zero-fill` (memory the segment\n\
         declares past its file content), `repaired` (a header field kuna rewrote so\n\
         the image parses) or `unknown`; segment carries the segment's table index,\n\
         name, extent, file extent and declared permissions (`r-x`, `---`). Where\n\
         segments overlap, kuna reads the lowest-starting one (the first listed among\n\
         equal starts; zero fill gives way to the next segment's bytes), and overlaps\n\
         lists every other segment declaring the range, with its file offset."
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(addr: u64, bytes: &[u8], mnemonic: &str, operands: &str) -> Row {
        Row {
            addr,
            size: bytes.len() as u64,
            bytes: bytes.to_vec(),
            mnemonic: mnemonic.into(),
            operands: operands.into(),
        }
    }

    /// The note names the addresses, counts what it cannot name, and says which
    /// move fixes it — under `--follow`, a different move for each reason a
    /// target is still without a row, and never "re-run with --follow".
    #[test]
    fn the_skipped_note_names_the_addresses_and_the_move_that_fixes_them() {
        let region = Region {
            start: 0x43d060,
            end: Some(0x43d0a0),
            name: None,
            derived: false,
            from_entry: false,
            mapped_end: None,
            memory: None,
            word_size: 1,
        };
        let note = |addrs: &[u64], why| skipped_note(addrs, why, &region, None);
        let one = note(&[0x43d092], Skip::Straight);
        assert!(one.contains("an address"), "{one}");
        assert!(one.contains("0x43d092"), "{one}");
        assert!(one.contains("--follow"), "{one}");

        let three = note(&[0x43d092, 0x43d0ae, 0x43d0c1], Skip::Straight);
        assert!(three.contains("3 addresses"), "{three}");
        assert!(three.contains("0x43d092, 0x43d0ae, 0x43d0c1"), "{three}");

        let many: Vec<u64> = (0..SKIPPED_NOTE_ADDRS as u64 + 3).map(|i| 0x1000 + i).collect();
        let crop = note(&many, Skip::Straight);
        assert!(crop.contains("and 3 more"), "{crop}");
        assert!(!crop.contains("0x1006"), "the seventh must not be spelled out: {crop}");

        let unreached = note(&[0x43d092], Skip::Unreached);
        assert!(unreached.contains("on its own"), "{unreached}");
        let undecodable = note(&[0x43d092], Skip::Undecodable);
        assert!(undecodable.contains("do not decode"), "{undecodable}");
        let past_window = note(&[0x43d0a2], Skip::PastWindow);
        assert!(past_window.contains("ends at 0x43d0a0"), "{past_window}");
        assert!(past_window.contains("--bytes"), "{past_window}");
        let past_count = skipped_note(&[0x43d092], Skip::PastBudget, &region, Some(4));
        assert!(past_count.contains("--count 4"), "{past_count}");
        assert!(past_count.contains("raise --count"), "{past_count}");
        let past_cap = note(&[0x43d092], Skip::PastBudget);
        let cap = format!("{DERIVED_INSTRUCTION_CAP}-instruction cap");
        assert!(past_cap.contains(&cap), "{past_cap}");
        for followed in [unreached, undecodable, past_window, past_count, past_cap] {
            assert!(followed.contains("0x43d0"), "{followed}");
            assert!(!followed.contains("re-run with --follow"), "already on: {followed}");
            assert!(!followed.contains("ran across"), "{followed}");
        }
    }

    /// Under `--follow` rows can overlap, so the listing's end is the furthest
    /// any row reaches, not the last row's own end.
    #[test]
    fn the_listing_ends_where_its_furthest_row_does() {
        let region = Region {
            start: 0x240,
            end: Some(0x24c),
            name: None,
            derived: false,
            from_entry: false,
            mapped_end: None,
            memory: None,
            word_size: 1,
        };
        let rows = vec![
            row(0x244, &[0xb8, 0xb8, 0x2a, 0x00, 0x00], "MOV", "EAX,0x2ab8"),
            row(0x245, &[0xb8, 0x2a], "MOV", "AX,0x2a"),
        ];
        assert_eq!(listed_end(&region, &rows), 0x249);
        let header = "# 2 instructions at 0x240 (0x240..0x249, 9 bytes)";
        assert!(render_text(&region, &rows, false).starts_with(header));
        assert_eq!(listed_end(&region, &[]), 0x240);
        assert_eq!(disasm::overlapping_rows(&rows), vec![0x245]);
    }

    #[test]
    fn a_data_row_spells_its_bytes_three_ways() {
        let r = DataRow { addr: 0x1000, bytes: (0u8..16).collect() };
        assert_eq!(r.hex(), "000102030405060708090a0b0c0d0e0f");
        assert_eq!(r.grouped(), "00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f");
        assert_eq!(r.ascii(), "................");
        let text = DataRow { addr: 0, bytes: b"kuna \x7f\"\\".to_vec() };
        assert_eq!(text.ascii(), "kuna .\"\\", "0x7f is not printable; 0x20 and quotes are");
    }

    #[test]
    fn the_view_flag_takes_three_spellings_and_nothing_else() {
        assert_eq!(parse_view("auto"), Ok(ViewRequest::Auto));
        assert_eq!(parse_view("code"), Ok(ViewRequest::Code));
        assert_eq!(parse_view("data"), Ok(ViewRequest::Data));
        assert!(parse_view("hex").is_err());
        let argv: Vec<String> =
            ["a.out", "0x1000", "--addr", "--as", "data"].iter().map(|s| s.to_string()).collect();
        assert_eq!(parse_args(&argv).unwrap().view, Some(ViewRequest::Data));
        // Unspecified stays unspecified, so each entry point can default it.
        assert_eq!(parse_args(&["a.out".into(), "main".into()]).unwrap().view, None);
        assert!(
            parse_args(&["a.out".into(), "main".into(), "--as".into(), "asm".into()]).is_err(),
            "an unknown view is a usage error"
        );
    }

    #[test]
    fn a_range_operand_needs_both_ends() {
        assert_eq!(split_range("0x1000-0x1040"), Some(("0x1000", "0x1040")));
        assert_eq!(split_range("0x1000..0x1040"), Some(("0x1000", "0x1040")));
        // A dash inside a name is a name, not a range: only a 0x-prefixed left
        // half opens one.
        assert_eq!(split_range("foo-bar"), None);
        assert_eq!(split_range("main"), None);
        assert_eq!(split_range("0x1000-"), None);
        // Both halves must read as addresses, so a dotted symbol stays a symbol.
        assert_eq!(split_range("std::vector..end"), None);
    }

    #[test]
    fn addresses_parse_with_or_without_the_prefix() {
        assert_eq!(parse_addr("0x401000"), Ok(0x401000));
        assert_eq!(parse_addr("401000"), Ok(0x401000));
        assert!(parse_addr("main").is_err());
    }

    #[test]
    fn the_target_and_the_binary_are_the_only_positionals() {
        let argv: Vec<String> =
            ["a.out", "main", "--json", "--count", "4"].iter().map(|s| s.to_string()).collect();
        let args = parse_args(&argv).expect("a well-formed command line");
        assert_eq!(args.binary, "a.out");
        assert_eq!(args.spec, "main");
        assert_eq!(args.count, Some(4));
        assert!(args.json && !args.by_address);

        assert!(parse_args(&["a.out".into()]).is_err(), "a missing target is a usage error");
        assert!(
            parse_args(&["a.out".into(), "main".into(), "extra".into()]).is_err(),
            "a third positional is a usage error"
        );
        assert!(
            parse_args(&["a.out".into(), "main".into(), "--count".into(), "0".into()]).is_err(),
            "--count 0 lists nothing and is a usage error"
        );
    }

    #[test]
    fn the_header_names_the_target_and_the_extent() {
        let region = Region {
            start: 0x1000,
            end: Some(0x1004),
            name: Some("main".into()),
            derived: true,
            from_entry: true,
            mapped_end: None,
            memory: None,
            word_size: 1,
        };
        let rows = vec![row(0x1000, &[0x55], "PUSH", "RBP"), row(0x1001, &[0x48, 0x89, 0xe5], "MOV", "RBP,RSP")];
        let text = render_text(&region, &rows, false);
        let mut lines = text.lines();
        assert_eq!(
            lines.next().unwrap(),
            "# 2 instructions at main @ 0x1000 (0x1000..0x1004, 4 bytes)"
        );
        assert_eq!(lines.next().unwrap(), "0x1000        55                    PUSH RBP");
        assert!(render_text(&region, &rows, true).contains("[truncated:"));
    }

    #[test]
    fn the_byte_header_counts_bytes_and_the_rows_are_xxd_shaped() {
        let region = Region {
            start: 0x400915,
            end: Some(0x400925),
            name: Some("s_400915".into()),
            derived: false,
            from_entry: false,
            mapped_end: None,
            memory: None,
            word_size: 1,
        };
        let rows = vec![DataRow { addr: 0x400915, bytes: b"Username: \0\x01\x02\x03\x04\x05".to_vec() }];
        let text = render_data_text(&region, &rows, false);
        let mut lines = text.lines();
        assert_eq!(
            lines.next().unwrap(),
            "# 16 bytes at s_400915 @ 0x400915 (0x400915..0x400925)"
        );
        assert_eq!(
            lines.next().unwrap(),
            "0x400915      55 73 65 72 6e 61 6d 65 3a 20 00 01 02 03 04 05  |Username: ......|"
        );
        assert!(render_data_text(&region, &rows, true).contains("[truncated:"));
    }

    /// An explicit `--as` is the caller's, and `auto` only ever flips on the
    /// loader's own classification — never on an entry, never on silence.
    #[test]
    fn the_view_choice_believes_the_caller_then_the_section_flags() {
        let data = section_flags::DATA | section_flags::READONLY;
        let code = section_flags::CODE | section_flags::READONLY;
        use ViewRequest::{Auto, Code as WantCode, Data as WantData};
        for (want, from_entry, flags, expect) in [
            (Auto, false, Some(data), View::Data),
            (Auto, false, Some(code), View::Code),
            // A section marked BOTH (a Mach-O `__text` carrying data attributes)
            // is code: the executable bit is the stronger claim.
            (Auto, false, Some(data | code), View::Code),
            // A discovered function is code wherever it was linked.
            (Auto, true, Some(data), View::Code),
            // No section covering the address: silence, not evidence.
            (Auto, false, None, View::Code),
            // The caller outranks all of it, in either direction.
            (WantCode, false, Some(data), View::Code),
            (WantData, true, Some(code), View::Data),
            (WantData, false, None, View::Data),
        ] {
            assert_eq!(
                decide_view(want, from_entry, flags),
                expect,
                "{want:?} / from_entry {from_entry} / flags {flags:?}"
            );
        }
    }

    fn dis_args(spec: &str, count: Option<usize>, bytes: Option<u64>) -> DisArgs {
        DisArgs {
            binary: "bin".into(),
            spec: spec.into(),
            by_address: false,
            view: None,
            count,
            bytes,
            follow: false,
            noreturn: BTreeMap::new(),
            json: false,
            options: Vec::new(),
            func_decls: Vec::new(),
            mode: None,
            slice: None,
            target: None,
            sleighpath: None,
            isa: None,
            raw_base: None,
            raw_regions: Vec::new(),
        }
    }

    #[test]
    fn a_window_is_the_callers_when_count_bytes_or_a_range_bounds_it() {
        for (spec, count, bytes, expect) in [
            ("main", Some(8), None, true),
            ("main", None, Some(64), true),
            ("0x401000", Some(1), None, true),
            ("0x401000-0x401040", None, None, true),
            ("0x401000..0x401040", None, None, true),
            // Nothing bounds these but the inventory's own function extent.
            ("main", None, None, false),
            ("0x401000", None, None, false),
        ] {
            assert_eq!(
                window_is_caller_bounded(&dis_args(spec, count, bytes)),
                expect,
                "{spec:?} / count {count:?} / bytes {bytes:?}"
            );
        }
    }

    /// The walk stops at the tighter of the two bounds, and says the image was
    /// the reason only when the image really was.
    #[test]
    fn the_image_bound_clips_the_walk_and_explains_itself_once() {
        let region = |end, mapped_end| Region {
            start: 0x1000,
            end,
            name: None,
            derived: false,
            from_entry: false,
            mapped_end,
            memory: None,
            word_size: 1,
        };
        assert_eq!(region(Some(0x1100), Some(0x1040)).stop(), Some(0x1040));
        assert_eq!(region(Some(0x1020), Some(0x1040)).stop(), Some(0x1020));
        assert_eq!(region(None, Some(0x1040)).stop(), Some(0x1040));
        assert_eq!(region(Some(0x1100), None).stop(), Some(0x1100));
        assert_eq!(region(None, None).stop(), None);

        // A `--count` walk has no byte stop, so it always reaches past.
        assert!(region(None, Some(0x1040)).reaches_past_image());
        assert!(region(Some(0x1100), Some(0x1040)).reaches_past_image());
        assert!(!region(Some(0x1040), Some(0x1040)).reaches_past_image());
        assert!(!region(Some(0x1100), None).reaches_past_image());

        // The note is for a walk the image cut short: it stopped on the bound
        // with the caller's count unmet.
        assert!(cut_short_by_image(&region(None, Some(0x1040)), Some(30), 9, 0x1040));
        // Stopped short of the bound -- something else ended it.
        assert!(!cut_short_by_image(&region(None, Some(0x1040)), Some(30), 9, 0x1030));
        // The count was met exactly on the bound: the ask ended it, not the image.
        assert!(!cut_short_by_image(&region(None, Some(0x1040)), Some(9), 9, 0x1040));
        // The caller asked for exactly the mapped bytes and got them.
        assert!(!cut_short_by_image(&region(Some(0x1040), Some(0x1040)), None, 4, 0x1040));
    }

    #[test]
    fn the_windowed_load_turns_the_discovery_walk_off_unless_the_caller_named_it() {
        let preset: Vec<(String, String)> =
            vec![("listing".into(), "off".into()), ("fast_funcdisc".into(), "on".into())];

        let suppressed = windowed_options(&preset, &[]);
        for name in WINDOW_SUPPRESSED {
            assert_eq!(
                suppressed.iter().filter(|(o, _)| o == name).next_back().map(|(_, v)| v.as_str()),
                Some("off"),
                "{name} must end the list off"
            );
        }

        // The caller's own `--option` is the last word: naming one skips it.
        let named: Vec<(String, String)> = vec![("fast_funcdisc".into(), "on".into())];
        let mut merged = preset.clone();
        merged.extend(named.clone());
        let kept = windowed_options(&merged, &named);
        assert_eq!(
            kept.iter().filter(|(o, _)| o == "fast_funcdisc").next_back().map(|(_, v)| v.as_str()),
            Some("on")
        );
        assert_eq!(
            kept.iter().filter(|(o, _)| o == "listing").next_back().map(|(_, v)| v.as_str()),
            Some("off")
        );
    }

    #[test]
    fn the_windowed_answer_stands_only_when_the_walk_could_not_have_changed_it() {
        let data = section_flags::DATA | section_flags::READONLY;
        let code = section_flags::CODE;
        let region = |name: Option<&str>, from_entry: bool| Region {
            start: 0x401000,
            end: Some(0x401040),
            name: name.map(str::to_string),
            derived: false,
            from_entry,
            mapped_end: None,
            memory: None,
            word_size: 1,
        };
        use ViewRequest::{Auto, Data as WantData};
        for (name, from_entry, section, want, expect) in [
            // Named from a fact the windowed load already held, in a section
            // whose view does not depend on there being an entry.
            (Some("main"), true, Some(code), Auto, true),
            (Some("sub_401000"), true, Some(data), Auto, true),
            (Some("g_table"), false, Some(code), Auto, true),
            (Some("g_table"), false, None, Auto, true),
            // Only the walk could name this one.
            (None, false, Some(code), Auto, false),
            // A data section renders as bytes here and as instructions if the
            // walk finds an entry, so the answer is not settled yet.
            (Some("g_table"), false, Some(data), Auto, false),
            // ...unless the caller pinned the view, which outranks the entry.
            (Some("g_table"), false, Some(data), WantData, true),
        ] {
            assert_eq!(
                windowed_answer_is_final(&region(name, from_entry), section, want),
                expect,
                "{name:?} / from_entry {from_entry} / section {section:?} / {want:?}"
            );
        }
    }
}
