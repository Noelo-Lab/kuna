//! kuna-wasm: the in-browser decompiler front-end.
//!
//! This is the *engine's* in-process path (`kuna_console::engine::
//! bootstrap_from_image` → `commit_pending_analysis` → loop
//! `decompile_func_full_with_override_dyn` + `print_c`) wrapped in a tiny,
//! dependency-light CLI that reads its inputs from the (virtual) filesystem and
//! writes JSON/C to stdout — exactly the contract a browser WASI shim provides.
//! The decompile loop and the project-export artifact builders are the shared
//! decompile-project core (`kuna_console::project`, also behind `kuna
//! decompile-all` / `kuna decompile-project`); this crate keeps only the
//! wasm-safe wrapper (`kuna-cli`'s subprocess/CLI machinery cannot compile for
//! `wasm32-wasip1`). The Node-WASI parity test in `integrations/web/test/`
//! pins native-vs-wasm output equality; the `--json` shape is the
//! `kuna decompile-all --json` fields plus a `"kind"`
//! (`"func"` | `"plt"` | `"thunk"` — [`kuna_console::classify`], shared with
//! `kuna decompile-graph`) on every function entry.
//!
//! Every command takes repeatable `--assert <directive>` — the CLI's override
//! plane ([`kuna_console::assertsyntax`] / [`kuna_console::assertions`]), applied
//! in the CLI's order — and reports what became of each directive in an
//! `assertions` array. `inspect`, `read`, `xrefs` and `strings` are the study
//! view's documents ([`inspect`]).
//!
//! # Why WASI
//! The decompiler touches the outside world only through plain `std::fs` path
//! reads (the binary via `LoadImage`, the SLEIGH `.sla`/`.pspec`/`.cspec`/
//! `.ldefs` via `scan_language_database`). Those map 1:1 onto a WASI virtual
//! filesystem, so this front-end runs in the browser with **zero** engine
//! changes. See `docs/web-integration.md`.

mod avr_hex;
mod data;
mod inspect;
mod json;
mod units;

use kuna_analysis::kuna_imageview::ObjectView;
use kuna_console::assertions::{Directive, Outcome};
use kuna_console::engine::{
    bootstrap_from_image, ConsoleProgram, EntrySelector, FunctionEntry,
};
use kuna_console::project::{
    build_asm, build_c, build_data, build_header, collect_dat_addrs, render_readme,
    decompile_export_targets, decompile_targets_with, DecompileOptions,
    FuncResult, ReadmeCounts, ReadmeFacts, ReadmeLayout, FAST_WHOLE_BINARY_FN_BUDGET_SECONDS,
};
use kuna_decomp::decompile_drive::{print_c_recompile_prelude, print_c_types};
// The per-function `kind` annotation, shared with `kuna decompile-graph`.
use kuna_console::classify::Classifier;

use json::{
    arr, assertions_json, json_object_location, json_opt_num, json_opt_str, json_str,
    json_str_array, Obj,
};
use units::Place;

/// How a command names its function. An address is in the target's units.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Selector {
    Name(String),
    Addr(u64),
}

impl Selector {
    fn parse(arg: &str) -> Self {
        match parse_addr(arg) {
            Some(vma) => Selector::Addr(vma),
            None => Selector::Name(arg.to_string()),
        }
    }
}

/// Parsed command.
#[derive(Debug)]
enum Cmd {
    /// Enumerate functions only (no per-function decompile; analysis follows
    /// the selected concrete mode).
    List,
    /// Decompile every CODE-backed function.
    DecompileAll,
    /// Decompile one function, selected by name.
    DecompileName(String),
    /// Decompile one function, selected by entry address.
    DecompileAddr(u64),
    /// Whole-binary project export (`.c`/`.h`/`.asm`/`README.md` as one JSON
    /// document); the payload is the display name the artifacts are named
    /// after. Whole binary only — no `--functions` subset on this surface.
    Project(String),
    /// One function with its token source map and instruction listing, the
    /// definitions of the types it names printed above it (`structdefs on`).
    Inspect(Selector),
    /// Raw image bytes (discovery off).
    Read { at: Place, len: u64 },
    /// One function's callers, callees and data references.
    Xrefs(Selector),
    /// Every string literal with the instructions that use it.
    Strings,
    /// The labelled, typed items around an address (or in `[addr, addr+len)`),
    /// with their bytes (discovery off).
    Data { at: Place, len: Option<u64> },
    /// The instructions that use the data in `[addr, addr+len)`.
    Uses { at: Place, len: u64 },
}

/// One front-end invocation: the argv of `kuna_wasm` as data.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub binary: &'a str,
    pub spec_root: &'a str,
    pub cmd: &'a str,
    /// The command's positional arguments (at most two).
    pub args: &'a [String],
    pub mode: Option<&'a str>,
    pub language: Option<&'a str>,
    /// The processor of a file that names none: an Intel HEX file needs one of
    /// the ids `targets` lists; no other file takes one.
    pub target: Option<&'a str>,
    /// `--assert` values, in order: directives or `@FILE`s of them.
    pub asserts: &'a [String],
}

/// Run the front-end with the automatic size-based mode policy.
///
/// `binary` and `spec_root` are (virtual) filesystem paths; `cmd`/`arg` come
/// from argv. Returns the stdout payload (JSON) on success.
pub fn run(binary: &str, spec_root: &str, cmd: &str, arg: Option<&str>) -> Result<String, String> {
    run_with_mode(binary, spec_root, cmd, arg, None)
}

/// Run the front-end with an explicit mode, no output language (the `auto`
/// policy applies).
pub fn run_with_mode(
    binary: &str,
    spec_root: &str,
    cmd: &str,
    arg: Option<&str>,
    requested_mode: Option<&str>,
) -> Result<String, String> {
    run_with(binary, spec_root, cmd, arg, requested_mode, None)
}

/// Run the front-end with an optional explicit mode and output language, and
/// no assertions ([`run_request`]).
pub fn run_with(
    binary: &str,
    spec_root: &str,
    cmd: &str,
    arg: Option<&str>,
    requested_mode: Option<&str>,
    requested_language: Option<&str>,
) -> Result<String, String> {
    let args: Vec<String> = arg.map(str::to_string).into_iter().collect();
    run_request(&Request {
        binary,
        spec_root,
        cmd,
        args: &args,
        mode: requested_mode,
        language: requested_language,
        target: None,
        asserts: &[],
    })
}

/// Parse the `--assert` values into directives. A directive is one line; a
/// value that does not parse is the whole run's error, spelled as the CLI
/// spells it (`--assert "<directive>": <why>`).
fn parse_asserts(values: &[String]) -> Result<Vec<Directive>, String> {
    let mut out = Vec::new();
    for value in values {
        if value.contains('\n') || value.contains('\r') {
            return Err(format!("--assert {value:?}: a directive is one line"));
        }
        out.extend(kuna_console::assertsyntax::parse_directive_flag(value)?);
    }
    Ok(out)
}

fn parse_command(cmd: &str, args: &[String], binary: &str) -> Result<Cmd, String> {
    let at_most = |n: usize| {
        if args.len() > n {
            Err(format!("`{cmd}` takes at most {n} argument(s), got {}", args.len()))
        } else {
            Ok(())
        }
    };
    let arg = args.first().map(String::as_str);
    Ok(match cmd {
        "list" => {
            at_most(0)?;
            Cmd::List
        }
        "decompile" => {
            at_most(1)?;
            match arg {
                None => Cmd::DecompileAll,
                Some(a) => match Selector::parse(a) {
                    Selector::Addr(vma) => Cmd::DecompileAddr(vma),
                    Selector::Name(name) => Cmd::DecompileName(name),
                },
            }
        }
        "project" => {
            at_most(1)?;
            // Display name defaults to the binary's basename (the CLI's
            // `<binary-filename>.kuna/` convention).
            let display = arg.map(str::to_string).unwrap_or_else(|| {
                std::path::Path::new(binary)
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| binary.to_string())
            });
            Cmd::Project(display)
        }
        "inspect" => {
            at_most(1)?;
            Cmd::Inspect(Selector::parse(arg.ok_or("`inspect` needs a function name or 0x address")?))
        }
        "xrefs" => {
            at_most(1)?;
            Cmd::Xrefs(Selector::parse(arg.ok_or("`xrefs` needs a function name or 0x address")?))
        }
        "strings" => {
            at_most(0)?;
            Cmd::Strings
        }
        "read" => {
            let [addr, len] = args else {
                return Err("`read` needs <[SPACE:]0xADDR> <LEN>".to_string());
            };
            let at = Place::parse(addr)
                .ok_or_else(|| format!("`read`: {addr:?} is not a 0x-prefixed address"))?;
            let len = parse_len(len)
                .filter(|&n| n > 0 && n <= inspect::READ_MAX)
                .ok_or_else(|| {
                    format!("`read`: length {len:?} must be 1..={} bytes", inspect::READ_MAX)
                })?;
            Cmd::Read { at, len }
        }
        "data" | "uses" => {
            let (addr, len) = match args {
                [addr] if cmd == "data" => (addr, None),
                [addr, len] => (addr, Some(len)),
                _ if cmd == "data" => return Err("`data` needs <[SPACE:]0xADDR> [LEN]".to_string()),
                _ => return Err("`uses` needs <[SPACE:]0xADDR> <LEN>".to_string()),
            };
            let at = Place::parse(addr)
                .ok_or_else(|| format!("`{cmd}`: {addr:?} is not a 0x-prefixed address"))?;
            let len = match len {
                None => None,
                Some(len) => Some(parse_len(len).filter(|&n| n > 0 && n <= data::DATA_MAX).ok_or_else(|| {
                    format!("`{cmd}`: length {len:?} must be 1..={} bytes", data::DATA_MAX)
                })?),
            };
            match len {
                Some(len) if cmd == "uses" => Cmd::Uses { at, len },
                _ => Cmd::Data { at, len },
            }
        }
        other => {
            return Err(format!(
                "unknown command: {other:?} (want `list`, `decompile`, `project`, `inspect`, `read`, `xrefs`, `strings`, `data`, `uses` or `targets`)"
            ))
        }
    })
}

/// Run one request.
///
/// For the mode, `None` and `Some("auto")` select `aggressive` below 500 KiB,
/// `reliable` from 500 KiB through just below 2 MiB, and `fast` at 2 MiB and
/// above, with `auto`'s own override (`ctypes` on) under every one of them.
///
/// (kuna outlang) For the language, `None` and `Some("auto")` follow the binary:
/// a Rust binary renders as Rust. `project` is excluded from that policy -- its
/// `.c`/`.h`/`.asm` export is C-shaped end to end -- so an explicit non-C
/// language is an error there rather than a broken export.
pub fn run_request(req: &Request) -> Result<String, String> {
    let binary = req.binary;
    if req.cmd == "targets" {
        return avr_hex::targets_json(binary);
    }
    let command = parse_command(req.cmd, req.args, binary)?;
    let directives = parse_asserts(req.asserts)?;
    let flash = kuna_console::kuna_avrhex::read(binary, req.target)?;

    let want_fast_funcdisc = command_wants_fast_funcdisc(&command);
    let requested = req.mode.unwrap_or("auto");
    let binary_size = if kuna_decomp::modes::mode_is_automatic(requested) {
        std::fs::metadata(binary)
            .map_err(|e| format!("could not read binary metadata for {binary}: {e}"))?
            .len()
    } else {
        0
    };
    let (mode, overrides) = resolve_mode(req.mode, binary_size)?;
    let language = resolve_language(binary, req.language, &command)?;
    let discovery = !matches!(command, Cmd::Read { .. } | Cmd::Data { .. });
    let mut prog = load_program(
        binary,
        flash.as_ref(),
        req.spec_root,
        &overrides,
        want_fast_funcdisc,
        language,
        &directives,
        discovery,
    )?;
    if let Some(seconds) = command_fn_budget_seconds(&command, mode) {
        prog.arch_mut().kuna_fn_budget = Some(std::time::Duration::from_secs(seconds));
    }
    answer(binary, prog, command)
}

/// Run a command on a program built with [`kuna_console::engine::Bootstrap::memory_map`].
/// Apply directives and commit pending analysis first. `binary` is a display name.
pub fn run_program(binary: &str, prog: ConsoleProgram, cmd: &str, args: &[String]) -> Result<String, String> {
    if prog.image_view().is_none() {
        return Err("run_program requires a memory map".into());
    }
    answer(binary, prog, parse_command(cmd, args, binary)?)
}

/// The document `command` asks of a loaded program; `binary` is the path it
/// reports, and an object file's walks read again.
fn answer(binary: &str, mut prog: ConsoleProgram, command: Cmd) -> Result<String, String> {
    let language = prog.arch().print().out_lang().print_name();
    fn classify(prog: &ConsoleProgram, binary: &str, entries: impl Iterator<Item = u64>) -> Classifier {
        if prog.image_view().is_some() {
            Classifier::from_object(prog, None, entries)
        } else {
            Classifier::new(prog, binary, entries)
        }
    }
    match command {
        Cmd::List => {
            // One record per entry address, alias names carried as data
            // (issue #197 — this used to dedup by (address, name), so one
            // function was listed once per name it carried).
            let entries = prog.function_entries_canonical();
            let classifier = classify(&prog, binary, entries.iter().map(|e| e.addr.get_offset()));
            let kinds: Vec<&'static str> = entries
                .iter()
                .map(|e| classifier.kind(&prog, &e.name, e.addr.get_offset()))
                .collect();
            Ok(list_json(binary, &prog, language, &entries, &kinds))
        }
        Cmd::Project(display) => project(binary, &mut prog, &display),
        Cmd::Read { at, len } => inspect::read_json(binary, &prog, &at, len, &prog.assertion_outcomes()),
        Cmd::Data { at, len } => data::data_json(binary, &prog, &at, len, &prog.assertion_outcomes()),
        Cmd::Uses { at, len } => {
            if let Some(view) = prog.image_view() {
                return data::uses_json(binary, &prog, &view, &at, len, &prog.assertion_outcomes());
            }
            let bytes = kuna_analysis::loader::elf_shdr::read_image(binary)
                .map_err(|e| format!("could not read {binary}: {e}"))?;
            let raw = kuna_analysis::loadimage_object::parse_object(&*bytes)
                .map_err(|e| format!("could not parse {binary}: {e}"))?;
            let view = kuna_analysis::loader::kuna_relocrebase::rebased_view(&raw, &bytes);
            let (file, _) = kuna_analysis::loader::kuna_relocrebase::select(raw, &bytes, &view);
            data::uses_json(binary, &prog, &ObjectView::new(&file), &at, len, &prog.assertion_outcomes())
        }
        Cmd::Xrefs(_) => {
            let target = resolve_targets(&prog, &command)?
                .into_iter()
                .next()
                .ok_or_else(|| "no function selected".to_string())?;
            if let Some(view) = prog.image_view() {
                return Ok(inspect::xrefs_json(binary, &prog, &view, &target, &prog.assertion_outcomes()));
            }
            let bytes = kuna_analysis::loader::elf_shdr::read_image(binary)
                .map_err(|e| format!("could not read {binary}: {e}"))?;
            let file = kuna_analysis::loadimage_object::parse_object(&*bytes)
                .map_err(|e| format!("could not parse {binary}: {e}"))?;
            Ok(inspect::xrefs_json(binary, &prog, &ObjectView::new(&file), &target, &prog.assertion_outcomes()))
        }
        Cmd::Strings => {
            if let Some(view) = prog.image_view() {
                return Ok(inspect::strings_json(binary, &prog, &view, None, &prog.assertion_outcomes()));
            }
            let bytes = kuna_analysis::loader::elf_shdr::read_image(binary)
                .map_err(|e| format!("could not read {binary}: {e}"))?;
            let raw = kuna_analysis::loadimage_object::parse_object(&*bytes)
                .map_err(|e| format!("could not parse {binary}: {e}"))?;
            let view = kuna_analysis::loader::kuna_relocrebase::rebased_view(&raw, &bytes);
            let (file, scanned) = kuna_analysis::loader::kuna_relocrebase::select(raw, &bytes, &view);
            let rebased = view.as_ref().filter(|v| v.bytes.as_ptr() == scanned.as_ptr());
            Ok(inspect::strings_json(binary, &prog, &ObjectView::new(&file), rebased, &prog.assertion_outcomes()))
        }
        Cmd::Inspect(ref selector) => {
            prog.arch_mut()
                .set_kuna_option("structdefs", "on")
                .map_err(|e| format!("option structdefs: {}", e.explain()))?;
            let targets = resolve_targets(&prog, &command)?;
            let classifier = classify(&prog, binary, prog.function_entries_canonical().iter().map(|e| e.addr.get_offset()));
            let opts = DecompileOptions {
                want_proto: true,
                want_provenance: true,
                want_tokens: true,
                single_target: true,
                ..DecompileOptions::default()
            };
            let out = decompile_targets_with(&mut prog, targets, &opts);
            let f = out
                .first()
                .ok_or_else(|| format!("no function selected by {selector:?}"))?;
            let kind = classifier.kind(&prog, &f.name, f.byte_address);
            Ok(inspect::inspect_json(binary, language, &prog, f, kind, &prog.assertion_outcomes()))
        }
        _ => {
            let targets = resolve_targets(&prog, &command)?;
            // Classify against the FULL deduped entry set (a single-function
            // decompile still needs every entry for the thunk-target test).
            let classifier = classify(&prog, binary, prog.function_entries_canonical().iter().map(|e| e.addr.get_offset()));
            // One function carries its line mappings; a whole-binary run does
            // not pay a second render per function for them.
            let opts = DecompileOptions {
                want_provenance: targets.len() == 1,
                single_target: targets.len() == 1,
                ..DecompileOptions::default()
            };
            let out = decompile_targets_with(&mut prog, targets, &opts);
            let kinds: Vec<&'static str> =
                out.iter()
                    .map(|f| classifier.kind(&prog, &f.name, f.byte_address))
                    .collect();
            Ok(result_json(binary, language, &out, &kinds, &prog.assertion_outcomes()))
        }
    }
}

fn command_wants_fast_funcdisc(command: &Cmd) -> bool {
    !matches!(
        command,
        Cmd::DecompileAddr(_)
            | Cmd::Inspect(Selector::Addr(_))
            | Cmd::Xrefs(Selector::Addr(_))
            | Cmd::Read { .. }
            | Cmd::Data { .. }
    )
}

fn command_fn_budget_seconds(command: &Cmd, mode: &str) -> Option<u64> {
    if mode == "fast" && matches!(command, Cmd::DecompileAll | Cmd::Project(_)) {
        Some(FAST_WHOLE_BINARY_FN_BUDGET_SECONDS)
    } else {
        None
    }
}

type Overrides = Vec<(&'static str, &'static str)>;

fn resolve_mode(
    requested: Option<&str>,
    binary_size: u64,
) -> Result<(&'static str, Overrides), String> {
    kuna_decomp::modes::resolve_overrides_for_size(requested, binary_size).ok_or_else(|| {
        let requested = requested.unwrap_or("auto");
        let known: Vec<&str> = kuna_decomp::modes::mode_names().collect();
        format!("unknown mode {requested:?} (known: {})", known.join(", "))
    })
}

/// The `project` command: the `kuna decompile-project` flow
/// (`decompile_project.rs::decompile_project`) with the folder write replaced
/// by one JSON document of the four artifacts. Whole binary only; the display
/// name (default: the binary's basename) names the artifacts. No
/// `canonicalize()` — WASI virtual paths are used as given.
fn project(binary: &str, prog: &mut ConsoleProgram, display: &str) -> Result<String, String> {
    prog.use_linkage_data_names();
    let targets = resolve_targets(prog, &Cmd::DecompileAll)?;
    if targets.is_empty() {
        return Err(format!("no functions discovered in {binary}"));
    }

    let mut results = decompile_export_targets(prog, targets);
    // Every artifact is address-ordered (the CLI's convention).
    results.sort_by(|a, b| a.address.cmp(&b.address).then_with(|| a.name.cmp(&b.name)));

    // `print_c_types` AFTER the decompile loop: user-defined types are interned
    // into the factory as functions decompile.
    let prelude = print_c_recompile_prelude(prog.arch());
    let types = print_c_types(prog.arch_mut());

    let header = build_header(display, &prelude, &types, &results)?;
    let data = build_data(prog, &prelude, &types, &results, None, false)?;
    let c_file = build_c(display, &results) + &data;
    let dat_addrs = collect_dat_addrs(&results);
    let asm = build_asm(prog, &results, &dat_addrs, display);
    // The wasm surface labels the README with the virtual display name (the
    // CLI prints its canonicalized on-disk path there).
    let facts = ReadmeFacts {
        data: !data.is_empty(),
        ..ReadmeFacts::snapshot(std::path::Path::new(binary), display, display, prog)
    };
    let readme = render_readme(&facts, Some(ReadmeCounts::of(&results)), ReadmeLayout::Standard);

    let ok = results.iter().filter(|r| r.error.is_none()).count();
    Ok(project_json(
        binary,
        display,
        results.len(),
        ok,
        &[
            (format!("{display}.c"), &c_file),
            (format!("{display}.h"), &header),
            (format!("{display}.asm"), &asm),
            ("README.md".to_string(), &readme),
        ],
        &prog.assertion_outcomes(),
    ))
}

/// The output language for this run: an explicit name, or the auto policy.
///
/// The auto policy follows the binary through `sourcelang::detect_compiler`, the
/// port of Ghidra's `SourceLanguageAnalyzer`. Detection is high-precision (a
/// `.comment` `rustc version` record, a `.rodata` signature, or a Rust-mangled
/// symbol), and a failure to parse the file leaves the C default in place -- the
/// policy can only ever ADD a language, never take one away.
fn resolve_language(
    binary: &str,
    requested: Option<&str>,
    command: &Cmd,
) -> Result<Option<&'static str>, String> {
    let explicit = match requested {
        None | Some("auto") | Some("") => None,
        Some(name) => Some(
            kuna_decomp::kuna_lang::OutLang::from_print_name(name)
                .ok_or_else(|| {
                    format!(
                        "unknown output language {name:?} (expected auto, or one of: {})",
                        kuna_decomp::kuna_lang::OutLang::names().join(", ")
                    )
                })?
                .print_name(),
        ),
    };
    if matches!(command, Cmd::Project(_)) {
        return match explicit {
            Some(name) if name != "c-language" => Err(format!(
                "project export is C-only in this release (got {name}); use `decompile`"
            )),
            // Never auto-select for the project export: it would turn a working
            // export into an error on every Rust binary.
            _ => Ok(None),
        };
    }
    if explicit.is_some() {
        return Ok(explicit);
    }
    let Ok(bytes) = kuna_analysis::loader::elf_shdr::read_image(binary) else {
        return Ok(None);
    };
    let Ok(file) = kuna_analysis::loadimage_object::parse_object(&*bytes) else {
        return Ok(None);
    };
    Ok(match kuna_analysis::sourcelang::effective_compiler(&file, &bytes) {
        kuna_analysis::sourcelang::Compiler::Rustc => Some("rust-language"),
        _ => None,
    })
}

/// Bootstrap the architecture from the binary and run the analysis commit — the
/// in-process `load file` + `read symbols`, then inject the `decompile-all`
/// surface's discovery defaults unless the selected mode owns those options
/// (matching the CLI's mode-then-explicit-default ordering).
///
/// EVERY command but `read` gets the injections, `list` included: in the
/// browser the inventory is a *product surface* (the sidebar is the only way to
/// reach a function), so an inventory that disagrees with the `project` export
/// is a missing-function bug, not a saved analysis. `kuna functions` makes the
/// opposite trade — cheap enumeration — because a native caller can always ask
/// `decompile-all` for the full set (DIV-53, `docs/web-integration.md` §2).
/// `read` (`discovery` false) needs no inventory at all, so it turns the
/// discovery walk off, as the CLI's caller-bounded listing does.
///
/// The directives land in the CLI's order: read-only propagation when a
/// `readonly` range implies it, the image-scoped ones (byte overlays) before
/// the analysis commit, the program-scoped ones after it; the function- and
/// symbol-scoped ones are dispatched by the decompile loop.
///
/// The mode's load-time overrides are in the environment while the image
/// loads, and the load-option environment is restored once the program is
/// built, so one request's mode never reaches a later request's load.
///
/// `flash` is what an Intel HEX file holds; the program is then built from that
/// and `binary` only names it.
fn load_program(
    binary: &str,
    flash: Option<&kuna_console::kuna_avrhex::Image>,
    spec_root: &str,
    overrides: &[(&'static str, &'static str)],
    want_fast_funcdisc: bool,
    language: Option<&str>,
    directives: &[Directive],
    discovery: bool,
) -> Result<ConsoleProgram, String> {
    let environment = kuna_decomp::kuna_loadoptions::EnvSnapshot::capture();
    for (option, value) in overrides {
        if let Some(variable) = load_time_env(option) {
            std::env::set_var(variable, value);
        }
    }
    let loaded =
        build_program(binary, flash, spec_root, overrides, want_fast_funcdisc, language, directives, discovery);
    environment.restore();
    loaded
}

/// The environment variable the loader reads a load-time mode override from.
fn load_time_env(option: &str) -> Option<&'static str> {
    match option {
        "macho-arm64e" => Some(kuna_decomp::kuna_macho_arm64e::MACHO_ARM64E_ENV),
        "ppc32picimports" => Some(kuna_decomp::kuna_ppc32picimports::ENV),
        _ => None,
    }
}

/// [`load_program`] with the load-time overrides already in the environment.
fn build_program(
    binary: &str,
    flash: Option<&kuna_console::kuna_avrhex::Image>,
    spec_root: &str,
    overrides: &[(&'static str, &'static str)],
    want_fast_funcdisc: bool,
    language: Option<&str>,
    directives: &[Directive],
    discovery: bool,
) -> Result<ConsoleProgram, String> {
    let spec_roots = vec![spec_root.to_string()];
    let mut prog = match flash {
        Some(image) => image.load(binary, kuna_console::engine::Bootstrap::new(&spec_roots)),
        None => bootstrap_from_image(binary, "", &spec_roots),
    }
    .map_err(|e| format!("could not build an architecture for {binary}: {}", e.explain()))?;

    let set = |prog: &mut ConsoleProgram, name: &str, value: &str| {
        prog.arch_mut()
            .set_kuna_option(name, value)
            .map_err(|e| format!("option {name}: {}", e.explain()))
    };
    for (name, value) in overrides {
        set(&mut prog, name, value)?;
    }
    if !want_fast_funcdisc {
        set(&mut prog, "fast_funcdisc", "off")?;
    }
    let mode_owns = |name: &str| overrides.iter().any(|(option, _)| *option == name);

    if !discovery {
        set(&mut prog, "listing", "off")?;
    } else if !mode_owns("listing") {
        set(&mut prog, "listing", "on")?;
    }
    if let Some(name) = language {
        prog.arch_mut()
            .set_print_language_checked(name)
            .map_err(|e| e.explain().to_string())?;
    }

    use object::Object;
    let non_x86_64 = if flash.is_some() {
        discovery
    } else if discovery && (!mode_owns("funcstart_patterns") || !mode_owns("aif")) {
        kuna_analysis::loader::elf_shdr::read_image(binary)
            .ok()
            .and_then(|bytes| {
                kuna_analysis::loadimage_object::parse_object(&*bytes)
                    .ok()
                    .map(|file| file.architecture() != object::Architecture::X86_64)
            })
            .unwrap_or(false)
    } else {
        false
    };
    if non_x86_64 && !mode_owns("funcstart_patterns") {
        set(&mut prog, "funcstart_patterns", "on")?;
    }
    if non_x86_64 && !mode_owns("aif") {
        set(&mut prog, "aif", "on")?;
    }

    if kuna_console::assertions::implies_readonly_propagation(directives) {
        prog.arch_mut().readonlypropagate = true;
    }
    if !directives.is_empty() {
        prog.set_assertions(directives.to_vec());
        kuna_console::assertions::apply_image_scoped(&mut prog);
    }
    prog.commit_pending_analysis()
        .map_err(|e| format!("read symbols (analysis commit) failed: {}", e.explain()))?;
    if !directives.is_empty() {
        kuna_console::assertions::apply_program_scoped(&mut prog);
    }
    Ok(prog)
}

/// Resolve the `(name, entry)` decompile targets for a `decompile` command.
fn resolve_targets(
    prog: &ConsoleProgram,
    command: &Cmd,
) -> Result<Vec<FunctionEntry>, String> {
    let one = |selector: &EntrySelector| units::resolve_body_entry(prog, selector).map(|entry| vec![entry]);
    match command {
        // Automatic whole-binary runs target code, not import pointer slots.
        Cmd::DecompileAll => Ok(prog.function_entries_executable()),
        // An ALIAS resolves too — collapsing the enumeration must not make a
        // name that used to select a function stop working.
        Cmd::DecompileName(want)
        | Cmd::Inspect(Selector::Name(want))
        | Cmd::Xrefs(Selector::Name(want)) => one(&EntrySelector::parse(want)),
        Cmd::DecompileAddr(vma) | Cmd::Inspect(Selector::Addr(vma)) | Cmd::Xrefs(Selector::Addr(vma)) => {
            one(&EntrySelector::Numeric(*vma))
        }
        Cmd::List | Cmd::Project(_) | Cmd::Read { .. } | Cmd::Strings | Cmd::Data { .. } | Cmd::Uses { .. } => {
            Err("this command selects no decompile targets".to_string())
        }
    }
}

/// Parse a `0x`-prefixed (or bare hex) address, else `None` (treat as a name).
fn parse_addr(s: &str) -> Option<u64> {
    let t = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    u64::from_str_radix(t, 16).ok()
}

/// A byte count: decimal, or `0x` hex.
fn parse_len(s: &str) -> Option<u64> {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => s.parse().ok(),
    }
}

// --- JSON (self-contained; the `decompile-all --json` fields + `kind`) ------

/// The `list` document:
/// `{binary, language, target, count, sections, known_types, assertions,
/// functions:[{name, address, address_hex, aliases, object_location, size, kind}]}`.
/// An address is in the target's units, as every selector takes it. `size` is
/// the entry's byte extent (`kuna_console::funcextent` — an upper
/// bound), so the browser inventory can rank its rows by weight without
/// decompiling every function.
/// `kinds` is parallel to `entries` (the classifier's verdict per entry).
fn list_json(
    binary: &str,
    prog: &ConsoleProgram,
    language: &str,
    entries: &[FunctionEntry],
    kinds: &[&'static str],
) -> String {
    let mut s = String::from("{\n");
    s.push_str(&format!("  \"binary\": {},\n", json_str(binary)));
    s.push_str(&format!("  \"language\": {},\n", json_str(language)));
    s.push_str(&format!("  \"target\": {},\n", inspect::target_json(prog)));
    s.push_str(&format!("  \"count\": {},\n", entries.len()));
    s.push_str(&format!(
        "  \"sections\": {},\n",
        inspect::sections_json(prog, &kuna_console::inspect::section_rows(prog))
    ));
    s.push_str(&format!("  \"known_types\": {},\n", inspect::known_types_json(prog)));
    s.push_str(&format!("  \"assertions\": {},\n", assertions_json(&prog.assertion_outcomes())));
    s.push_str("  \"functions\": [");
    for (i, e) in entries.iter().enumerate() {
        let addr = prog.output_code_offset(e.addr.get_offset());
        s.push_str(if i == 0 { "\n" } else { ",\n" });
        s.push_str("    {");
        s.push_str(&format!("\"name\": {}, ", json_str(&e.name)));
        s.push_str(&format!("\"address\": {}, ", addr));
        s.push_str(&format!("\"address_hex\": {}, ", json_str(&format!("0x{addr:x}"))));
        s.push_str(&format!("\"aliases\": {}, ", json_str_array(&e.aliases)));
        s.push_str(&format!(
            "\"object_location\": {}, ",
            json_object_location(e.object_location.as_ref())
        ));
        s.push_str(&format!("\"size\": {}, ", e.size));
        s.push_str(&format!("\"kind\": {}", json_str(kinds[i])));
        s.push('}');
    }
    s.push_str(if entries.is_empty() { "]\n}" } else { "\n  ]\n}" });
    s
}

/// A function's `warnings`, each `{kind,message,line,address}`.
pub(crate) fn warnings_json(warnings: &[kuna_decomp::kuna_functionwarnings::Warning]) -> String {
    arr(warnings.iter().map(|w| {
        Obj::new()
            .str("kind", &w.kind())
            .str("message", &w.message())
            .num("line", w.line)
            .opt_num("address", w.address)
            .end()
    }))
}

/// The `decompile` document (`decompile_all.rs::result_json`'s fields with
/// `kind` after `address_hex`). `kinds` is parallel to `funcs`.
fn result_json(
    binary: &str,
    language: &str,
    funcs: &[FuncResult],
    kinds: &[&'static str],
    assertions: &[Outcome],
) -> String {
    let mut s = String::from("{\n");
    s.push_str(&format!("  \"binary\": {},\n", json_str(binary)));
    s.push_str(&format!("  \"language\": {},\n", json_str(language)));
    s.push_str(&format!("  \"count\": {},\n", funcs.len()));
    s.push_str(&format!("  \"assertions\": {},\n", assertions_json(assertions)));
    s.push_str("  \"functions\": [");
    for (i, f) in funcs.iter().enumerate() {
        s.push_str(if i == 0 { "\n" } else { ",\n" });
        s.push_str("    {\n");
        s.push_str(&format!("      \"name\": {},\n", json_str(&f.name)));
        s.push_str(&format!("      \"address\": {},\n", f.address));
        s.push_str(&format!("      \"address_hex\": {},\n", json_str(&format!("0x{:x}", f.address))));
        s.push_str(&format!("      \"aliases\": {},\n", json_str_array(&f.aliases)));
        s.push_str(&format!(
            "      \"object_location\": {},\n",
            json_object_location(f.object_location.as_ref())
        ));
        s.push_str(&format!("      \"kind\": {},\n", json_str(kinds[i])));
        s.push_str(&format!("      \"size\": {},\n", f.size));
        s.push_str(&format!("      \"code\": {},\n", json_opt_str(f.code.as_deref())));
        s.push_str(&format!("      \"error\": {},\n", json_opt_str(f.error.as_deref())));
        s.push_str(&format!("      \"unstructured_gotos\": {},\n", f.unstructured_gotos()));
        s.push_str(&format!("      \"warnings\": {},\n", warnings_json(&f.warnings)));
        s.push_str(&format!(
            "      \"line_mappings\": {},\n",
            arr(f.line_mappings.iter().map(|m| {
                Obj::new()
                    .num("line_number", m.line_number)
                    .raw("addresses", &arr(m.addresses.iter().map(u64::to_string)))
                    .end()
            }))
        ));
        s.push_str(&format!(
            "      \"types\": {},\n",
            arr(f.types.iter().map(|t| {
                Obj::new().str("name", &t.name).str("definition", &t.definition).num("size", t.size).end()
            }))
        ));
        s.push_str("      \"variables\": [");
        for (j, v) in f.variables.iter().enumerate() {
            s.push_str(if j == 0 { "\n" } else { ",\n" });
            s.push_str("        {");
            s.push_str(&format!("\"name\": {}, ", json_str(&v.name)));
            s.push_str(&format!("\"type\": {}, ", json_str(&v.type_name)));
            s.push_str(&format!("\"kind\": {}, ", json_str(v.kind())));
            s.push_str(&format!("\"arg_index\": {}, ", json_opt_num(v.arg_index.map(|i| i as i64))));
            s.push_str(&format!("\"stack_offset\": {}, ", json_opt_num(v.stack_offset)));
            s.push_str(&format!("\"size\": {}, ", v.size));
            s.push_str(&format!(
                "\"line_numbers\": {}, ",
                arr(v.line_numbers.iter().map(usize::to_string))
            ));
            s.push_str(&format!("\"addresses\": {}", arr(v.addresses.iter().map(u64::to_string))));
            s.push('}');
        }
        s.push_str(if f.variables.is_empty() { "]\n" } else { "\n      ]\n" });
        s.push_str("    }");
    }
    s.push_str(if funcs.is_empty() { "]\n}" } else { "\n  ]\n}" });
    s
}

/// The `project` document:
/// `{binary, name, count, ok, failed, assertions, files:{"<display>.c":…,
/// "<display>.h":…, "<display>.asm":…, "README.md":…}}` — the four artifact
/// bodies as (large) JSON strings, `json_str`-escaped.
fn project_json(
    binary: &str,
    display: &str,
    count: usize,
    ok: usize,
    files: &[(String, &String)],
    assertions: &[Outcome],
) -> String {
    let mut s = String::from("{\n");
    s.push_str(&format!("  \"binary\": {},\n", json_str(binary)));
    s.push_str(&format!("  \"name\": {},\n", json_str(display)));
    s.push_str(&format!("  \"count\": {},\n", count));
    s.push_str(&format!("  \"ok\": {},\n", ok));
    s.push_str(&format!("  \"failed\": {},\n", count - ok));
    s.push_str(&format!("  \"assertions\": {},\n", assertions_json(assertions)));
    s.push_str("  \"files\": {");
    for (i, (name, text)) in files.iter().enumerate() {
        s.push_str(if i == 0 { "\n" } else { ",\n" });
        s.push_str(&format!("    {}: {}", json_str(name), json_str(text)));
    }
    s.push_str(if files.is_empty() { "}\n}" } else { "\n  }\n}" });
    s
}

#[cfg(test)]
mod study_tests;

#[cfg(test)]
mod word_tests;

#[cfg(test)]
mod carmel_tests;

#[cfg(test)]
mod tests {
    use super::{command_fn_budget_seconds, command_wants_fast_funcdisc, resolve_mode, Cmd, Place, Selector};
    use kuna_console::project::FAST_WHOLE_BINARY_FN_BUDGET_SECONDS;
    use kuna_decomp::modes::{AUTO_FAST_MIN_BYTES, AUTO_RELIABLE_MIN_BYTES};
    use std::path::PathBuf;

    #[test]
    fn auto_mode_uses_exact_browser_size_boundaries() {
        assert_eq!(
            resolve_mode(Some("auto"), AUTO_RELIABLE_MIN_BYTES - 1).unwrap().0,
            "aggressive"
        );
        assert_eq!(
            resolve_mode(Some("auto"), AUTO_RELIABLE_MIN_BYTES).unwrap().0,
            "reliable"
        );
        assert_eq!(resolve_mode(None, AUTO_FAST_MIN_BYTES - 1).unwrap().0, "reliable");
        assert_eq!(resolve_mode(None, AUTO_FAST_MIN_BYTES).unwrap().0, "fast");
        for size in [0, AUTO_RELIABLE_MIN_BYTES, AUTO_FAST_MIN_BYTES] {
            assert!(resolve_mode(None, size).unwrap().1.contains(&("ctypes", "on")));
        }
        assert!(!resolve_mode(Some("reliable"), 0).unwrap().1.contains(&("ctypes", "on")));
    }

    #[test]
    fn explicit_mode_overrides_binary_size() {
        assert_eq!(resolve_mode(Some("fast"), 1).unwrap().0, "fast");
        assert_eq!(
            resolve_mode(Some("aggressive"), 4 * AUTO_FAST_MIN_BYTES).unwrap().0,
            "aggressive"
        );
        assert!(resolve_mode(Some("turbo"), 1).unwrap_err().contains("unknown mode"));
    }

    #[test]
    fn each_command_takes_only_its_own_positionals() {
        let code = |address: u64| Place { space: None, address };
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let parse = |cmd: &str, a: &[&str]| super::parse_command(cmd, &args(a), "bin");
        assert!(matches!(parse("list", &[]), Ok(Cmd::List)));
        assert!(parse("list", &["main"]).unwrap_err().contains("at most 0"));
        assert!(matches!(parse("decompile", &[]), Ok(Cmd::DecompileAll)));
        assert!(matches!(parse("decompile", &["0x1198"]), Ok(Cmd::DecompileAddr(0x1198))));
        assert!(parse("decompile", &["main", "x"]).is_err());
        assert!(matches!(parse("inspect", &["main"]), Ok(Cmd::Inspect(Selector::Name(_)))));
        assert!(parse("inspect", &[]).is_err());
        assert!(matches!(parse("read", &["0x10", "16"]), Ok(Cmd::Read { at, len: 16 }) if at == code(0x10)));
        assert!(matches!(parse("read", &["0x10", "0x10"]), Ok(Cmd::Read { at, len: 16 }) if at == code(0x10)));
        assert!(matches!(parse("read", &["DATA:0x10", "4"]), Ok(Cmd::Read { at, len: 4 })
            if at == Place { space: Some("DATA".into()), address: 0x10 }));
        assert!(parse("read", &[":0x10", "4"]).is_err());
        assert!(parse("read", &["DATA:10", "4"]).is_err());
        assert!(parse("read", &["0x10"]).is_err());
        assert!(parse("read", &["16", "16"]).is_err());
        assert!(matches!(parse("xrefs", &["0x1161"]), Ok(Cmd::Xrefs(Selector::Addr(0x1161)))));
        assert!(matches!(parse("project", &[]), Ok(Cmd::Project(name)) if name == "bin"));
        assert!(matches!(parse("strings", &[]), Ok(Cmd::Strings)));
        assert!(parse("strings", &["flag"]).unwrap_err().contains("at most 0"));
        assert!(matches!(parse("data", &["0x4040"]), Ok(Cmd::Data { at, len: None }) if at == code(0x4040)));
        assert!(matches!(parse("data", &["0x4040", "64"]), Ok(Cmd::Data { at, len: Some(64) }) if at == code(0x4040)));
        assert!(parse("data", &["4040"]).is_err());
        assert!(parse("data", &["0x4040", "0"]).is_err());
        assert!(parse("data", &[]).is_err());
        assert!(matches!(parse("uses", &["0x4040", "0x20"]), Ok(Cmd::Uses { at, len: 32 }) if at == code(0x4040)));
        assert!(parse("uses", &["0x4040"]).is_err());
        assert!(matches!(parse("uses", &["DATA:0x10", "2"]), Ok(Cmd::Uses { at, len: 2 })
            if at == Place { space: Some("DATA".into()), address: 0x10 }));
        assert!(parse("frobnicate", &[]).is_err());
    }

    #[test]
    fn only_address_selection_skips_fast_discovery() {
        assert!(!command_wants_fast_funcdisc(&Cmd::DecompileAddr(0x1234)));
        assert!(command_wants_fast_funcdisc(&Cmd::DecompileName("sub_1234".into())));
        assert!(command_wants_fast_funcdisc(&Cmd::DecompileAll));
        assert!(command_wants_fast_funcdisc(&Cmd::Project("binary".into())));
        assert!(command_wants_fast_funcdisc(&Cmd::List));
        assert!(command_wants_fast_funcdisc(&Cmd::Strings));
        assert!(!command_wants_fast_funcdisc(&Cmd::Inspect(Selector::Addr(0x1234))));
        assert!(command_wants_fast_funcdisc(&Cmd::Inspect(Selector::Name("main".into()))));
        assert!(!command_wants_fast_funcdisc(&Cmd::Read { at: Place { space: None, address: 0x1234 }, len: 4 }));
    }

    #[test]
    fn fast_whole_binary_commands_use_the_short_watchdog() {
        assert_eq!(command_fn_budget_seconds(&Cmd::List, "fast"), None);
        assert_eq!(
            command_fn_budget_seconds(&Cmd::DecompileAll, "fast"),
            Some(FAST_WHOLE_BINARY_FN_BUDGET_SECONDS)
        );
        assert_eq!(
            command_fn_budget_seconds(&Cmd::Project("binary".into()), "fast"),
            Some(FAST_WHOLE_BINARY_FN_BUDGET_SECONDS)
        );
        assert_eq!(command_fn_budget_seconds(&Cmd::DecompileAddr(0x1234), "fast"), None);
        assert_eq!(
            command_fn_budget_seconds(&Cmd::DecompileName("main".into()), "fast"),
            None
        );
        assert_eq!(command_fn_budget_seconds(&Cmd::DecompileAll, "reliable"), None);
        assert_eq!(
            command_fn_budget_seconds(&Cmd::Project("binary".into()), "aggressive"),
            None
        );
    }

    #[test]
    fn fast_project_exports_discovered_wasm_bodies() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .canonicalize()
            .unwrap();
        let binary = root.join("decompiler/crates/kuna-analysis/tests/fixtures/pdb_prog.exe");
        let specs = root.join("specs");
        let result = super::run_with_mode(
            binary.to_str().unwrap(),
            specs.to_str().unwrap(),
            "project",
            Some("pdb_prog.exe"),
            Some("fast"),
        );
        let json = result.expect("WASM fast project");
        assert!(
            json.contains("@ 0x140001000"),
            "hidden direct callee missing: {json}"
        );
        assert!(
            json.contains("return a1 * 7 + a0 * 3;"),
            "hidden direct callee has no real body: {json}"
        );
    }

    /// Direct browser decompilation uses body-bearing selection too; inventory
    /// remains free to retain this same import symbol for call binding.
    #[test]
    fn wasm_direct_decompile_refuses_an_executable_section_iat_slot() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .canonicalize()
            .unwrap();
        let binary =
            root.join("decompiler/crates/kuna-analysis/tests/fixtures/pe_iatincode_i386.exe");
        let specs = root.join("specs");
        let expected = "identifies import VirtualAlloc at 0x401000; \
                        the IAT slot contains a loader-written pointer, not a function body";
        for selector in ["VirtualAlloc", "0x401000"] {
            match super::run_with_mode(
                binary.to_str().unwrap(),
                specs.to_str().unwrap(),
                "decompile",
                Some(selector),
                Some("reliable"),
            ) {
                Err(error) => {
                    assert!(error.contains(expected), "{selector}: {error}");
                    assert!(!error.contains("CARRY1("), "{selector}: {error}");
                }
                Ok(json) => panic!("{selector} unexpectedly emitted a WASM result: {json}"),
            }
        }
    }

    /// The browser sidebar is built from `list`, so anything `project` exports
    /// but `list` omits is unreachable in the UI. `list` used to skip the
    /// discovery injections (`kuna functions`' cheap-enumeration trade), which
    /// on a non-x86-64 target hid every prologue-scan/AIF-found function: a
    /// 1.1 MiB i386 PE listed 308 entries while its own project export carried
    /// 3015 functions.
    #[test]
    fn reliable_list_inventory_covers_the_project_export() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .canonicalize()
            .unwrap();
        // Non-x86-64: the funcstart-pattern and AIF injections are arch-gated,
        // and this is the family the browser was losing functions on.
        let binary = root.join("decompiler/crates/kuna-analysis/tests/fixtures/entrymain_arm");
        let specs = root.join("specs");
        let run = |cmd: &str, arg: Option<&str>| {
            super::run_with_mode(
                binary.to_str().unwrap(),
                specs.to_str().unwrap(),
                cmd,
                arg,
                Some("reliable"),
            )
        };
        let list = run("list", None).expect("WASM reliable list");
        let project = run("project", Some("entrymain_arm")).expect("WASM reliable project");

        let listed: Vec<&str> = list.match_indices("\"address_hex\": \"").map(|(i, m)| {
            let rest = &list[i + m.len()..];
            &rest[..rest.find('"').unwrap()]
        }).collect();
        let exported: Vec<&str> = project.match_indices("@ 0x").map(|(i, _)| {
            let rest = &project[i + 2..];
            let end = rest.find(|c: char| !c.is_ascii_hexdigit() && c != 'x').unwrap();
            &rest[..end]
        }).collect();

        assert!(!exported.is_empty(), "project exported no functions: {project}");
        for addr in &exported {
            assert!(
                listed.contains(addr),
                "{addr} is in the project export but not in the sidebar inventory \
                 (listed {}, exported {})",
                listed.len(),
                exported.len()
            );
        }
    }

    #[test]
    fn relocatable_selectors_and_object_locations_reach_wasm() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .canonicalize()
            .unwrap();
        let binary = root.join(
            "decompiler/crates/kuna-analysis/tests/fixtures/entry_selectors_x86_64.o",
        );
        let specs = root.join("specs");
        let run = |cmd: &str, arg: Option<&str>| {
            super::run_with_mode(
                binary.to_str().unwrap(),
                specs.to_str().unwrap(),
                cmd,
                arg,
                Some("reliable"),
            )
        };
        let list = run("list", None).expect("WASM relocatable list");
        assert_eq!(list.matches("\"name\": \"duplicate_local\"").count(), 2);
        assert!(
            list.contains(
                "\"object_location\": {\"section_index\": 4, \"section\": \".text.selector_a\", \"offset\": 0, \"offset_hex\": \"0x0\"}"
            ),
            "{list}"
        );
        assert!(
            list.contains(
                "\"object_location\": {\"section_index\": 6, \"section\": \".text.selector_b\", \"offset\": 0, \"offset_hex\": \"0x0\"}"
            ),
            "{list}"
        );

        let error = run("decompile", Some("duplicate_local"))
            .expect_err("duplicate WASM name must be ambiguous");
        assert!(error.contains("ambiguous"), "{error}");
        assert!(error.contains(".text.selector_a+0x0"), "{error}");
        assert!(error.contains(".text.selector_b+0x0"), "{error}");

        let selected = run("decompile", Some("6:0x0"))
            .expect("WASM section-index selector must decompile");
        assert!(selected.contains("\"count\": 1"), "{selected}");
        assert!(
            selected.contains(
                "\"object_location\": {\"section_index\": 6, \"section\": \".text.selector_b\", \"offset\": 0, \"offset_hex\": \"0x0\"}"
            ),
            "{selected}"
        );
        assert!(selected.contains("return 2;"), "{selected}");
    }
}
