//! `kuna decompile` — the Rust port of `kuna/decompile.py`, plus its
//! machine-readable mode.
//!
//! The ordinary TEXT surface drives `decomp_dbg` with the same console command language
//! the datatests use (`load file` / `read symbols` / `option` /
//! `load function` | `load addr` / `decompile` / `openfile write <tmp>` /
//! `print C` / `closefile`), capturing the decompiled C through the bulk-output
//! redirect so interactive prompts never pollute it, and prints the captured C —
//! byte-identical to the Python tool.
//!
//! `--json` answers the same question in `decompile-all`'s record shape: a
//! `functions` array holding the one function that was asked for, with its
//! address, size, variables, line mappings and per-record `error`. It is not a
//! second dialect and not a second implementation — [`run_in_process`] routes the
//! selection through `decompile_all`'s own parser, decompile loop and
//! serializer, so an agent parses ONE shape whichever command it reached for.
//! That path loads the binary in-process rather than spawning `decomp_dbg`,
//! which is why the `decomp_dbg`-only flags are refused rather than ignored.
//! Explicit Rust signature application uses this same in-process path for text.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use kuna_console::engine::{ArmIsa, ARM_ISA_ENV};
use kuna_console::kuna_buildstamp;

use crate::args::take_value;
use crate::decompile_all::{self, Args as AllArgs, DriverDefaults};
use crate::paths;

mod script;
use script::{build_script_for_input, reject_unquotable};

/// Options parsed for a `decompile` invocation.
pub struct DecompileArgs {
    pub binary: String,
    pub target: String,
    pub by_address: bool,
    pub bfd_target: Option<String>,
    pub raw: bool,
    pub regions: bool,
    pub options: Vec<(String, String)>,
    /// Run the first by-name attempt with `fast_funcdisc off` after every other
    /// option; a name miss retries without it ([`defers_fast_funcdisc`]).
    pub defer_fast_funcdisc: bool,
    pub kasserts: Vec<String>,
    /// `--define-function <start[-end][=name] | @file>` (repeatable): the
    /// caller-declared function boundaries, lowered to `function bounds` lines.
    pub func_decls: Vec<crate::funcdecl::FuncDecl>,
    /// `--assert <directive> | @FILE` (repeatable), lowered to console lines
    /// by [`build_script_for_input`].
    pub assertions: Vec<kuna_console::assertions::Directive>,
    /// `--assert-strict`: a rejected directive makes the run exit non-zero.
    pub assert_strict: bool,
    pub decomp_dbg: Option<String>,
    pub sleighpath: Option<String>,
    /// Mach-O fat / universal slice override (`--slice <arch>`, e.g. `x86_64` /
    /// `arm64`). Picks which arch slice of a universal binary is loaded; absent
    /// ⇒ the deterministic default (x86-64 → arm64 → first present). Exported as
    /// `KUNA_MACHO_SLICE` onto the subprocess (read at the dispatch slice peel).
    pub slice: Option<String>,
    /// Explicit ARM instruction-set state for every mapped code section.
    pub isa: Option<ArmIsa>,
    /// Treat the input as a headerless contiguous image.
    pub raw_image: bool,
    /// Address assigned to raw file offset zero.
    pub base: Option<u64>,
    /// The per-function memory limit in MiB (`0` off), handed to `decomp_dbg`
    /// as its `--max-fn-memory`; `None` hands it the cgroup default.
    pub max_fn_memory: Option<u64>,
    /// The per-function wall-clock budget in seconds (`0` off), handed to
    /// `decomp_dbg` as its `--max-fn-seconds`.
    pub max_fn_seconds: u64,
}

/// A 0x-prefixed token auto-selects address mode (a bare hex-looking token is a
/// function name; use `--addr` for bare numeric addresses) — `_looks_like_addr`.
pub(crate) fn looks_like_addr(target: &str) -> bool {
    target.starts_with("0x") || target.starts_with("0X")
}

/// Whether a by-name selection skips a preset's `fast_funcdisc` walk on its first
/// attempt: only when the resolved `options` turn the walk on, not when the caller
/// named the option, and not for an engine placeholder spelling (`sub_<hex>`,
/// `FUN_<hex>`, `func_0x<hex>`), whose entry may exist only because that walk
/// found it.
fn defers_fast_funcdisc(target: &str, explicit: bool, options: &[(String, String)]) -> bool {
    let walk_on = options
        .iter()
        .rev()
        .find(|(name, _)| name == "fast_funcdisc")
        .is_some_and(|(_, value)| value == "on");
    let placeholder = ["sub_", "FUN_", "func_"].iter().any(|prefix| {
        target.strip_prefix(prefix).is_some_and(|rest| {
            let digits = rest.strip_prefix("0x").unwrap_or(rest);
            !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_hexdigit())
        })
    });
    walk_on && !explicit && !placeholder
}

fn parse_cli_address(value: &str) -> Result<u64, String> {
    let value = value.trim();
    let digits = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .unwrap_or(value);
    u64::from_str_radix(digits, 16).map_err(|_| format!("invalid address {value:?}"))
}

/// The console prompt `decomp_dbg` writes before echoing each command; a
/// transcript line can therefore carry it as a prefix.
const CONSOLE_PROMPT: &str = "[decomp]>";

/// The console's exception→prefix grammar
/// (`decompiler/crates/kuna-console/src/ifacedecomp.rs (execute)`), which that
/// module documents as byte-faithful and load-bearing: a command that raised
/// prints exactly one of these and the session continues.
const CONSOLE_DIAGNOSTICS: [&str; 7] = [
    "Execution error: ",
    "Command parsing error: ",
    "Low-level ERROR: ",
    "Parse ERROR: ",
    "Function ERROR: ",
    "Decoding ERROR: ",
    "ERROR: ",
];

/// Strip the prompt a transcript line may carry, and the surrounding whitespace.
fn console_text(trimmed: &str) -> &str {
    trimmed.strip_prefix(CONSOLE_PROMPT).unwrap_or(trimmed).trim()
}

/// The real reason `load file` failed, recovered from the transcript.
///
/// `IfcLoadFile`'s error arm (`decompiler/crates/kuna-console/src/ifacedecomp.rs`)
/// writes `{e.explain()}` and then `Could not create architecture`, both to
/// stdout, so the escaped `LowlevelError` is the line before the trigger. `None`
/// means nothing but the command echo precedes it — no reason was printed, and
/// the caller keeps the generic wording.
fn arch_failure_reason(out: &str) -> Option<String> {
    let mut prev: Option<&str> = None;
    for raw in out.lines() {
        let trimmed = raw.trim();
        let line = console_text(trimmed);
        if line == "Could not create architecture" {
            let reason = prev?;
            if reason.starts_with(CONSOLE_PROMPT) {
                return None;
            }
            return Some(reason.to_string());
        }
        if !line.is_empty() {
            prev = Some(trimmed);
        }
    }
    None
}

/// The reason an `option` command failed, recovered from the transcript.
///
/// `IfcOption` hands a kuna stage-model name to `Architecture::set_kuna_option`
/// and an upstream one to `OptionDatabase::set`, and reports either one's
/// refusal of the VALUE as an `Execution error:`. The script this driver pipes
/// on stdin is not a *pushed* script, though, and `errorisdone` is only forced
/// for those (`kuna_console::interface (push_script_state)`), so the session
/// survives the refusal and `print C` still renders C — built without the
/// decision the run asked for. The in-process surfaces refuse the same value
/// outright (`decompile_all.rs (apply_one_option)`); this is the wording they
/// use, so both answer a bad `--option NAME VALUE` the same way.
///
/// The NAME comes from the command echo rather than from the caller's list, so
/// the answer always names the pair that was actually refused.
fn option_failure(out: &str) -> Option<String> {
    let mut option: Option<&str> = None;
    for raw in out.lines() {
        let trimmed = raw.trim();
        let line = console_text(trimmed);
        if line.is_empty() {
            continue;
        }
        if trimmed.starts_with(CONSOLE_PROMPT) {
            option = line
                .strip_prefix("option ")
                .and_then(|rest| rest.split_whitespace().next());
            continue;
        }
        let Some(name) = option else {
            continue;
        };
        for prefix in CONSOLE_DIAGNOSTICS {
            if let Some(reason) = line.strip_prefix(prefix) {
                let reason = reason.trim();
                if !reason.is_empty() {
                    return Some(format!("option {name}: {reason}"));
                }
            }
        }
    }
    None
}

/// The reason the analysis commit failed, recovered from the transcript.
///
/// `IfcReadSymbols` maps a failed `commit_pending_analysis` to an
/// `IfaceExecutionError` and the console prints it and **keeps the session
/// alive**, so `print C` still renders C — built from a program whose debug
/// facts were only partially applied and cannot be re-committed. The diagnostic
/// is attributed to the command whose echo precedes it, so a later command's
/// error is never misreported as this one.
fn read_symbols_failure(out: &str) -> Option<String> {
    let mut in_read_symbols = false;
    for raw in out.lines() {
        let trimmed = raw.trim();
        let line = console_text(trimmed);
        if line.is_empty() {
            continue;
        }
        if trimmed.starts_with(CONSOLE_PROMPT) {
            in_read_symbols = line.split_whitespace().eq(["read", "symbols"]);
            continue;
        }
        if !in_read_symbols {
            continue;
        }
        for prefix in CONSOLE_DIAGNOSTICS {
            if let Some(reason) = line.strip_prefix(prefix) {
                let reason = reason.trim();
                if !reason.is_empty() {
                    return Some(reason.to_string());
                }
            }
        }
    }
    None
}

/// The reason the selection command failed, recovered from the transcript.
///
/// `load function` / `load addr` resolve through the shared selector model
/// (`kuna_console::engine::ConsoleProgram::resolve_entry`), whose ambiguity
/// report spans several lines — the diagnostic line plus one line per candidate
/// — so everything the console printed for that command is the reason.
fn selection_failure(out: &str) -> Option<String> {
    let mut in_load = false;
    let mut reason: Option<String> = None;
    for raw in out.lines() {
        let trimmed = raw.trim();
        let line = console_text(trimmed);
        if trimmed.starts_with(CONSOLE_PROMPT) {
            if reason.is_some() {
                break;
            }
            let mut words = line.split_whitespace();
            in_load = words.next() == Some("load")
                && matches!(words.next(), Some("function") | Some("addr"));
            continue;
        }
        if !in_load || line.is_empty() {
            continue;
        }
        match &mut reason {
            Some(collected) => {
                collected.push('\n');
                collected.push_str(raw.trim_end());
            }
            None => {
                for prefix in CONSOLE_DIAGNOSTICS {
                    if let Some(text) = line.strip_prefix(prefix) {
                        let text = text.trim();
                        if !text.is_empty() {
                            reason = Some(text.to_string());
                        }
                        break;
                    }
                }
            }
        }
    }
    reason
}

/// Inspect the combined stdout+stderr for the recognized fatal-error strings —
/// port of `_check_errors`.  Returns an error message if one is found.
///
/// The architecture arm must stay ahead of the analysis-commit arm: a failed
/// `load file` leaves no image, so every later command — `read symbols`
/// included — answers `No load image present`, which is a consequence, not the
/// reason. The option arm sits between the two, for that reason in both
/// directions: a dead image answers every `option` line the same way, and a
/// refused option is the earliest thing that can make a later command fail.
/// `allow_external` is false for raw images because their entries must have
/// mapped bytes.
fn check_errors(
    out: &str,
    target: &str,
    binary: &str,
    by_address: bool,
    allow_external: bool,
) -> Option<String> {
    if out.contains("Could not discover root of Ghidra installation") {
        return Some(
            "decomp_dbg could not find SLEIGH specs; pass --sleighpath or set SLEIGHHOME".into(),
        );
    }
    if out.contains("Could not create architecture") {
        // Byte-identical to the in-process surfaces'
        // `decompile_all.rs (load_program)` wording, so all four commands answer
        // one binary-load failure the same way; the generic string survives only
        // where the console printed no reason at all.
        return Some(match arch_failure_reason(out) {
            Some(reason) => {
                let msg = format!("could not build an architecture for {binary}: {reason}");
                if reason.contains("No sleigh specification") {
                    format!("{msg}\nnote: {}", paths::SPECS_HINT)
                } else {
                    msg
                }
            }
            None => format!(
                "could not build an architecture for {binary} (unsupported/!recognized binary)"
            ),
        });
    }
    if let Some(reason) = option_failure(out) {
        return Some(reason);
    }
    if let Some(reason) = read_symbols_failure(out) {
        return Some(format!("read symbols (analysis commit) failed: {reason}"));
    }
    if !by_address && is_unknown_function(out) {
        // The selector model knows what the image DOES carry; this surface only
        // has the transcript. So its explanation wins where it has one, and the
        // stripped-binary advice is the answer only when it has none.
        let hint = name_miss_hint(out).unwrap_or_else(|| {
            "for a stripped binary pass an address with --addr".to_string()
        });
        return Some(format!("no function {target:?} in {binary}; {hint}"));
    }
    // An ambiguous or unmapped selector is answered by the selector model, whose
    // report names every candidate. Return it verbatim: the transcript dump the
    // caller falls back to is capped at its FIRST 2000 characters, which in the
    // default mode is all option chatter, so the answer would be cut off.
    // A proven undefined external is not a bad selector. Other entries with
    // missing bytes remain selection failures.
    if !(allow_external && is_undefined_external_entry(out)) {
        if let Some(reason) = selection_failure(out) {
            if reason.contains("per-function decompile budget exceeded")
                || reason.contains("per-function memory limit exceeded")
            {
                return Some(format!("decompilation failed for {target} in {binary}: {reason}"));
            }
            return Some(reason);
        }
    }
    None
}

/// Whether the console answered "there is no function by that name here".
///
/// The three spellings are the selector model's own
/// (`ConsoleProgram::resolve_entry` → `EntryLookupError`) plus the engine's
/// `Unknown function name:`. It is a MISS, not an ambiguity and not a load
/// failure, which is what makes it safe to answer with a second, wider attempt.
fn is_unknown_function(out: &str) -> bool {
    out.contains("Unknown function name:")
        || out.contains("no function matches")
        || out.contains("Bad namespace:")
}

/// (kuna, issue #666) What the console said about a name miss beyond the miss
/// itself — a near-miss spelling, or that the image names functions and none is
/// spelled that way.
///
/// `EntryLookupError::NotFound` renders that as a `; `-separated tail on its own
/// line; a bare `no function matches "x"` carries none, which is the stripped
/// image the `--addr` advice exists for.
fn name_miss_hint(out: &str) -> Option<String> {
    let reason = selection_failure(out)?;
    let (_selector, hint) = reason.strip_prefix("no function matches ")?.split_once("\"; ")?;
    let hint = hint.trim();
    (!hint.is_empty()).then(|| hint.to_string())
}

/// The console identifies undefined externals from the selected entry's
/// provenance. Missing bytes alone do not identify an external.
fn is_undefined_external_entry(out: &str) -> bool {
    selection_failure(out).as_deref() == Some("Selected entry is an undefined external symbol")
}

/// The console's per-function abort notice: `IfcDecompile` catches a
/// recoverable pipeline abort, prints `Skipping <name>: <reason>` and keeps
/// going (so `print C` still renders a shell).  Without this the CLI would
/// report success for a function that produced nothing.
///
/// Returns `(function name, reason)` for the first such notice.
fn find_pipeline_failure(out: &str) -> Option<(String, String)> {
    for line in out.lines() {
        // The console prompt is written before the command echo, so an output
        // line can carry it as a prefix.
        let line = line.trim_start().strip_prefix("[decomp]>").unwrap_or(line).trim_start();
        let Some(rest) = line.strip_prefix("Skipping ") else {
            continue;
        };
        let rest = rest.trim();
        if rest.is_empty() {
            continue;
        }
        return Some(match rest.split_once(": ") {
            Some((name, reason)) => (name.to_string(), reason.trim().to_string()),
            None => (rest.to_string(), String::new()),
        });
    }
    None
}

/// Recover one [`Outcome`](kuna_console::assertions::Outcome) per `--assert`
/// directive from the `decomp_dbg` transcript.
///
/// The console's exception grammar is byte-faithful and load-bearing
/// (`ifacedecomp::execute`, and [`CONSOLE_DIAGNOSTICS`] already parses it): a
/// command that raised prints exactly one diagnostic prefix and the session
/// continues.  So a directive is `applied` unless a diagnostic follows the echo
/// of the console line it lowered to — which is the only signal this surface
/// has, since the C comes back through a file redirect and not the transcript.
///
/// A directive whose echo is absent entirely (the script never got that far —
/// the load failed) is reported as rejected rather than silently applied.
fn assertion_outcomes(
    out: &str,
    directives: &[kuna_console::assertions::Directive],
    selected: Option<&str>,
) -> Vec<kuna_console::assertions::Outcome> {
    use kuna_console::assertions::Outcome;
    if directives.is_empty() {
        return Vec::new();
    }
    let prototype_warning = out.lines().rev().find_map(|raw| {
        console_text(raw.trim()).strip_prefix("Prototype input warning for ")?.rsplit_once('\t')
    });
    let call_warnings: Vec<(&str, &str)> = out
        .lines()
        .filter_map(|raw| console_text(raw.trim()).strip_prefix("Prototype call warning for ")?.rsplit_once('\t'))
        .collect();
    let failures = command_failures(out);
    let late: std::collections::BTreeSet<&str> =
        out.lines().filter_map(|raw| console_text(raw.trim()).strip_prefix("Applied ")).collect();
    let applied_late = |line: &str| late.contains(line.trim());
    let refusals: String = out
        .lines()
        .filter(|raw| console_text(raw.trim()).starts_with("Rejected "))
        .flat_map(|raw| [raw, "\n"])
        .collect();
    let out = refusals.as_str();
    let mut outcomes: Vec<Outcome> = directives
        .iter()
        .map(|directive| {
            let (kind, phase, subphase) = directive.body.coords();
            let missing = |func: &str| {
                let found = failures.get(crate::assertdecl::named_line(func).as_str()).cloned().flatten();
                found.map(|reason| format!("{reason}{}", kuna_console::assertions::naming_hint(directives, func)))
            };
            let (detail, fatal) = match crate::assertdecl::console_form(directive, selected) {
                Ok(form) => match failures
                    .get(form.line.as_str())
                    .cloned()
                    .unwrap_or_else(|| Some(SCRIPT_NOT_REACHED.into()))
                {
                    // An edit that failed is tried again once one in its way was undone.
                    Some(_) if applied_late(&form.line) => (None, false),
                    Some(reason) => match pipeline_refusal(out, &form.line) {
                        Some(last) => (Some(last), true),
                        None => (Some(form.elsewhere.as_deref().and_then(missing).unwrap_or(reason)), false),
                    },
                    None if form.elsewhere.is_some() => {
                        let func = form.elsewhere.unwrap_or_default();
                        // A run that selected by address may have selected this function.
                        if selected.is_some() {
                            return directive.skipped(&func);
                        }
                        (Some(crate::assertdecl::unbindable(&func)), false)
                    }
                    // The console line itself ran clean, which for a DEFERRED
                    // directive says only that it was taken: an `override flow`
                    // answers "Successfully added override" and is applied later,
                    // at flow time, where it can still be refused.
                    None => match pipeline_refusal(out, &form.line) {
                        Some(reason) => (Some(reason), true),
                        None => (crate::assertdecl::callee_of(directive, selected).and_then(missing), false),
                    },
                },
                // Nothing was emitted for it: the directive names a function this
                // run did not decompile, and the reason is the report row.
                Err(detail) => (Some(detail), false),
            };
            Outcome {
                directive: directive.raw.clone(),
                kind,
                phase,
                subphase,
                status: if detail.is_none() { "applied" } else { "rejected" },
                detail,
                fatal,
                warnings: Vec::new(),
            }
        })
        .collect();
    if let Some((line, reason)) = prototype_warning {
        if let Some(i) = directives.iter().rposition(|d| {
            matches!(d.body, kuna_console::assertions::Body::Prototype { .. })
                && crate::assertdecl::console_form(d, selected).is_ok_and(|form| form.line == line)
        }) {
            outcomes[i].status = "rejected";
            outcomes[i].detail = Some(reason.to_owned());
        }
    }
    for (line, warning) in call_warnings {
        if let Some(i) = directives.iter().rposition(|d| {
            matches!(d.body, kuna_console::assertions::Body::Prototype { .. })
                && crate::assertdecl::console_form(d, selected).is_ok_and(|form| form.line == line)
        }) {
            if !outcomes[i].warnings.iter().any(|w| w == warning) {
                outcomes[i].warnings.push(warning.to_owned());
            }
        }
    }
    let applied: Vec<bool> = outcomes.iter().map(|o| o.status == "applied").collect();
    let binds = |d: &kuna_console::assertions::Directive| {
        crate::assertdecl::console_form(d, selected).is_ok_and(|form| form.elsewhere.is_none())
    };
    for i in kuna_console::assertions::restated_callees(directives, |i| applied[i], binds) {
        outcomes[i] = kuna_console::assertions::restated_callee(&directives[i]);
    }
    for i in kuna_console::assertions::restated_call_prototypes(directives, |i| applied[i], binds) {
        outcomes[i] = kuna_console::assertions::restated(&directives[i]);
    }
    kuna_console::assertions::note_replaced_data_names(directives, &mut outcomes);
    outcomes
}

/// Every command the transcript echoes, with the first diagnostic the console
/// printed for it (`None` when it ran clean).  One pass, so a run that carries
/// a header's worth of directives does not rescan the transcript for each.
fn command_failures(out: &str) -> std::collections::BTreeMap<&str, Option<String>> {
    let mut failures: std::collections::BTreeMap<&str, Option<String>> = Default::default();
    let mut current: Option<&str> = None;
    for raw in out.lines() {
        let trimmed = raw.trim();
        let text = console_text(trimmed);
        if trimmed.starts_with(CONSOLE_PROMPT) {
            failures.entry(text).or_default();
            current = Some(text);
            continue;
        }
        let Some(command) = current.filter(|_| !text.is_empty()) else { continue };
        let reason = CONSOLE_DIAGNOSTICS
            .iter()
            .filter_map(|prefix| text.strip_prefix(prefix).map(str::trim))
            .find(|reason| !reason.is_empty());
        if let (Some(reason), Some(slot @ None)) = (reason, failures.get_mut(command)) {
            *slot = Some(reason.to_string());
        }
    }
    failures
}

/// The diagnostic the console printed for the command `line`, or `None` when it
/// ran clean.  `Some` for a command whose echo never appears at all — a script
/// that stopped early did not apply it.
fn command_failure(out: &str, line: &str) -> Option<String> {
    match command_failures(out).remove(line) {
        Some(reason) => reason,
        None => Some(SCRIPT_NOT_REACHED.into()),
    }
}

/// [`command_failure`]'s answer for a command whose echo never appears.
const SCRIPT_NOT_REACHED: &str = "the console script did not reach this directive";

/// The reason the pipeline REFUSED the directive that lowered to `line`, or
/// `None` when it was not refused.
///
/// A `flow` override cannot be applied when the `override flow` command runs —
/// there is no IR yet — so the console accepts it, tries it at flow time and, if
/// `Funcdata::overrideFlow` will not take it, prints `Rejected <command>:
/// <reason>` after the `decompile`.  Matching on the command's own spelling is
/// what pairs the line back to the directive that sent it.
fn pipeline_refusal(out: &str, line: &str) -> Option<String> {
    let prefix = format!("Rejected {line}: ");
    for raw in out.lines() {
        let text = console_text(raw.trim());
        if let Some(reason) = text.strip_prefix(&prefix) {
            let reason = reason.trim();
            if !reason.is_empty() {
                return Some(reason.to_string());
            }
        }
    }
    None
}

/// The per-function abort the console reported by RAISING on the `decompile`
/// command, rather than by swallowing it into the `Skipping` notice
/// ([`find_pipeline_failure`]).
///
/// Both leave the same thing behind — the previous, un-decompiled `Funcdata`,
/// which `print C` renders as a brace-matched shell — so a text-surface caller
/// that reads only stdout cannot tell either from a genuinely empty function.
/// The JSON surface has always reported this one (it drives the engine in
/// process and sees the error directly); the text surface exited 0 with an empty
/// body and an empty stderr.
fn decompile_command_failure(out: &str) -> Option<String> {
    match command_failure(out, "decompile") {
        Some(reason) if reason != SCRIPT_NOT_REACHED => Some(reason),
        _ => None,
    }
}

/// Why `print C` refused to render, e.g. a function whose rendering ran past
/// what the drive left of `--max-fn-seconds`; `None` when it did not refuse.
fn print_command_failure(out: &str) -> Option<String> {
    match command_failure(out, "print C") {
        Some(reason) if reason != SCRIPT_NOT_REACHED => Some(reason),
        _ => None,
    }
}

/// The engine's panic, as `<location> <message>`, read off its stderr.
fn engine_panic(stderr: &str) -> Option<String> {
    let mut lines = stderr.lines();
    let at = lines.find_map(|line| line.split_once("panicked at ").map(|(_, at)| at.trim()))?;
    let message = lines.next().map(str::trim).unwrap_or_default();
    Some(format!("{} {message}", at.trim_end_matches(':')).trim_end().to_string())
}

/// The function the console last announced (`Decompiling <name>`), so a failure
/// report names the same function the JSON surface's does.
fn decompiling_name(out: &str) -> Option<String> {
    out.lines().rev().find_map(|raw| {
        console_text(raw.trim()).strip_prefix("Decompiling ").map(|n| n.trim().to_string())
    })
}

/// Owns a private output file, closing its handle before the console opens it.
fn temp_path(prefix: &str, suffix: &str) -> Result<tempfile::TempPath, String> {
    tempfile::Builder::new()
        .prefix(prefix)
        .suffix(suffix)
        .tempfile()
        .map(|file| file.into_temp_path())
        .map_err(|error| format!("could not create temporary output file: {error}"))
}

/// One `kuna decompile` run: the rendered C, the optional `--regions` dump, and
/// — when the pipeline aborted for the requested function — the failure report
/// (`kuna decompile` exits non-zero on it; see `docs/cli.md`).
struct DecompileOutcome {
    c: String,
    regions: Option<String>,
    failure: Option<String>,
    /// One row per `--assert` directive, recovered from the transcript.
    assertions: Vec<kuna_console::assertions::Outcome>,
    /// The name the console decompiled under, for a diagnostic that has to say
    /// which function it is about -- `--addr` selection names an address, and
    /// the transcript is where the resolved name lives on this surface.
    name: String,
    /// The function an `--addr` selection lands inside, when not at an entry.
    interior: Option<crate::interior::Interior>,
    /// (kuna #1288) The note for a selection past the end of the flow of the
    /// function in front of it.
    past_flow: Option<String>,
}

/// Run the decompile and return its [`DecompileOutcome`].
fn decompile(args: &DecompileArgs) -> Result<DecompileOutcome, String> {
    let binary = std::fs::canonicalize(&args.binary)
        .map_err(|_| format!("binary not found: {}", args.binary))?;
    let binary = binary.to_string_lossy().to_string();
    reject_unquotable("binary path", &binary)?;

    let engine = match &args.decomp_dbg {
        Some(d) if !Path::new(d).exists() => {
            return Err(format!("decomp_dbg not found at {d} (--decomp-dbg)"));
        }
        Some(d) => paths::Program { path: PathBuf::from(d), subcommand: None },
        None => paths::decomp_dbg()?,
    };
    let pinned_by = match &args.decomp_dbg {
        Some(_) => Some("--decomp-dbg"),
        None => paths::pinned_by("KUNA_DECOMP_DBG"),
    };

    let specs = match &args.sleighpath {
        Some(s) => PathBuf::from(s),
        None => paths::require_specs_dir()?,
    };

    let mut by_address = args.by_address;
    if !by_address && looks_like_addr(&args.target) {
        by_address = true;
    }

    let out_path = temp_path("kuna_c_", ".c")?;
    let regions_path = if args.regions {
        Some(temp_path("kuna_regions_", ".txt")?)
    } else {
        None
    };
    // These are ours, but their directory is the caller's `TMPDIR`.
    reject_unquotable("temp directory", &out_path.display().to_string())?;
    if let Some(rp) = &regions_path {
        reject_unquotable("temp directory", &rp.display().to_string())?;
    }

    // (kuna, RE-need `analysis-generated-function-name`) The driver defaults, split
    // in two. `base` is what this surface injects on the FIRST attempt — the DIV-15
    // Listing and the DIV-120 instruction-budget policy, neither of which touches the
    // entry set.
    // `discovery` is the DIV-20/DIV-68 non-x86-64 bundle the IN-PROCESS drivers also
    // inject (`decompile_all::load_program`), and it is held back for a second attempt
    // rather than injected up front.
    //
    // Held back because the bundle is not free: it changes the ENTRY SET, and the
    // entries it adds are not all real. On i386 and PPC64 the prologue matcher seeds a
    // start a few bytes inside a function it already knew (PPC64 ELFv2's local entry
    // point, 8 bytes past the global one), and `funcboundflow` then truncates the outer
    // function's flow at that seed — so injecting it unconditionally would turn a
    // correct `kuna decompile __do_global_ctors_aux` body into an empty husk on every
    // non-x86-64 image. Measured, not assumed: a before/after sweep over every function
    // of all 33 non-x86-64 fixtures found 8 such truncations and no other difference.
    //
    // So the wider inventory is paid for only where it is the ANSWER: a by-name
    // selection that missed. That is exactly the reported gap — `kuna functions` prints
    // a discovery-generated name that `kuna decompile` then refuses — and nothing that
    // already resolved changes at all.
    let full = decompile_all::driver_default_options(&binary, true, true, &args.options);
    let (base, discovery): (Vec<_>, Vec<_>) = full
        .into_iter()
        .partition(|(name, _)| matches!(*name, "listing" | "errortoomanyinstructions"));

    // The selected function's name, or `None` for an `--addr` run — what decides
    // whether a `<func>::`-qualified directive binds to the selection.
    let selected: Option<&str> = if by_address { None } else { Some(args.target.as_str()) };
    // (kuna `calleereginputs`) Only the default decides here: naming `custom` or
    // `usercall` takes the in-process driver, and a `--kassert` counts hits of the
    // one drive it precedes, so a run that states any keeps its first.
    let decide_registers = args.kasserts.is_empty()
        && !args.options.iter().any(|(name, _)| name == "calleereginputs")
        && decompile_all::custom_may_apply(&binary, args.slice.as_deref(), args.bfd_target.as_deref());
    let attempt = |injected: &[(&'static str, &'static str)], defer_fast_funcdisc: bool| {
        let script = build_script_for_input(
            args,
            &binary,
            by_address,
            &out_path,
            injected,
            defer_fast_funcdisc,
            regions_path.as_deref(),
        );
        let script = if decide_registers { script::decide_registers(&script) } else { script };

        let mut cmd = engine.command();
        cmd.arg("-s").arg(&specs).env("SLEIGHHOME", &specs);
        match args.max_fn_memory {
            Some(0) => {}
            Some(mib) => {
                cmd.arg("--max-fn-memory").arg(mib.to_string());
            }
            None => {
                cmd.arg("--max-fn-memory").arg("cgroup");
            }
        }
        if args.max_fn_seconds > 0 {
            cmd.arg("--max-fn-seconds").arg(args.max_fn_seconds.to_string());
        }
        cmd.env(
            kuna_buildstamp::PARENT_ENV,
            kuna_buildstamp::identity(kuna_buildstamp::ChildKind::Engine),
        );
        match args.isa {
            Some(isa) => {
                cmd.env(ARM_ISA_ENV, isa.as_str());
            }
            None => {
                cmd.env_remove(ARM_ISA_ENV);
            }
        }
        crate::loadtime::apply_to_command(&mut cmd, &args.options, args.slice.as_deref());
        let output = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                if let Some(mut sin) = child.stdin.take() {
                    let _ = sin.write_all(script.as_bytes());
                }
                child.wait_with_output()
            })
            .map_err(|e| (format!("failed to run decomp_dbg: {e}"), false))?;

        let stdout_text = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr_text = kuna_buildstamp::report(
            kuna_buildstamp::ChildKind::Engine,
            String::from_utf8_lossy(&output.stderr).into_owned(),
            "decomp_dbg",
            &engine.path,
            pinned_by,
        );
        let forwarded = |line: &&str| line.starts_with("[kuna target] ") || line.starts_with("[kuna] MH_FILESET: ");
        for note in stderr_text.lines().filter(forwarded) {
            kuna_base::notes::say_once(&binary, note);
        }
        let combined = format!("{stdout_text}\n{stderr_text}");
        for sentence in kuna_console::kuna_declaredbytes::from_transcript(&stdout_text) {
            kuna_base::notes::say_once(&binary, &format!("warning: {sentence}"));
        }
        for line in crate::fid::report::from_transcript(&stdout_text) {
            kuna_base::notes::say_once(&binary, line);
        }
        if let Some(msg) = check_errors(
            &combined,
            &args.target,
            &binary,
            by_address,
            !args.raw_image,
        ) {
            // Widening the inventory cannot rescue a refused `--option`, and one
            // can look like a name miss: `option noreturn <not a function>`
            // puts `Unknown function name:` in the transcript.
            let retryable = !by_address
                && is_unknown_function(&combined)
                && option_failure(&combined).is_none();
            return Err((msg, retryable));
        }

        let mut c_text = String::new();
        if let Ok(mut fh) = std::fs::File::open(&out_path) {
            let _ = fh.read_to_string(&mut c_text);
        }
        let c_text = trim_newlines(&c_text);
        if c_text.trim().is_empty() {
            // An EXTERNAL, not a failure: the selected entry has no mapped bytes
            // because its definition lives in another module (a relocatable
            // object's undefined symbol). Those carry an
            // address only so a call to one renders by name. Say so, rather than
            // dumping a console transcript whose "Unable to load N bytes" reads
            // like a decompiler defect. The whole-binary surfaces answer the same
            // way through `kuna_console::project::decompile_targets`, which asks
            // the engine directly (`ConsoleProgram::entry_bytes_mapped`); this
            // path drives `decomp_dbg` as a subprocess and so reads its
            // provenance-specific report.
            if !args.raw_image && is_undefined_external_entry(&combined) {
                return Ok(DecompileOutcome {
                    c: format!(
                        "// {}: external symbol -- no code at this address in this module",
                        args.target
                    ),
                    regions: None,
                    failure: None,
                    assertions: assertion_outcomes(&script::last_drive_transcript(&stdout_text), &args.assertions, selected),
                    name: args.target.clone(),
                    interior: None,
                    past_flow: None,
                });
            }
            if let Some(reason) = print_command_failure(&stdout_text) {
                let func = decompiling_name(&stdout_text).unwrap_or_else(|| args.target.clone());
                return Err((format!("decompilation failed for {func} in {binary}: {reason}"), false));
            }
            if let Some(panic) = engine_panic(&stderr_text) {
                let func = decompiling_name(&stdout_text).unwrap_or_else(|| args.target.clone());
                return Err((format!("decompiler panicked on {func} in {binary}: {panic}"), false));
            }
            return Err((
                format!(
                    "no C output for {:?} in {}; decompiler said:\n{}",
                    args.target,
                    binary,
                    combined.trim().chars().take(2000).collect::<String>()
                ),
                false,
            ));
        }
        // The pipeline aborted for this function: the console kept the session
        // alive and `print C` rendered the un-decompiled shell above, so the C
        // is non-empty and only this notice distinguishes the failure from a
        // genuinely empty function.  Report it; `run` exits non-zero.
        // (kuna `calleereginputs`) Where the function was decompiled again, the
        // verdict is the last drive's, whose text is the one printed.
        let last_drive = stdout_text.rfind("[decomp]> decompile").filter(|_| decide_registers).unwrap_or(0);
        let drive = &stdout_text[last_drive..];
        let failure = find_pipeline_failure(drive)
            .or_else(|| {
                let reason = decompile_command_failure(drive)?;
                let func = decompiling_name(&stdout_text)
                    .unwrap_or_else(|| args.target.clone());
                Some((func, reason))
            })
            .map(|(func, reason)| {
            let mut msg = format!("decompilation failed for {func} in {binary}: {reason}");
            let note = stderr_text.trim();
            if !note.is_empty() {
                msg.push_str("\nnote: decomp_dbg stderr:\n");
                msg.push_str(&note.chars().take(2000).collect::<String>());
            }
            msg
        });

        let mut regions_text = None;
        if let Some(rp) = &regions_path {
            let mut buf = String::new();
            if let Ok(mut fh) = std::fs::File::open(rp) {
                let _ = fh.read_to_string(&mut buf);
            }
            regions_text = Some(trim_newlines(&buf));
        }
        Ok(DecompileOutcome {
            c: c_text,
            regions: regions_text,
            failure,
            assertions: assertion_outcomes(&script::last_drive_transcript(&stdout_text), &args.assertions, selected),
            name: decompiling_name(&stdout_text).unwrap_or_else(|| args.target.clone()),
            interior: crate::interior::from_transcript(&stdout_text),
            past_flow: crate::interior::past_flow_from_transcript(&stdout_text),
        })
    };

    let deferred = args.defer_fast_funcdisc && !by_address;
    let mut result = attempt(&base, deferred);
    if deferred && matches!(&result, Err((_, true))) {
        result = attempt(&base, false);
    }
    if !discovery.is_empty() && matches!(&result, Err((_, true))) {
        let widened: Vec<(&'static str, &'static str)> =
            base.iter().chain(discovery.iter()).copied().collect();
        result = attempt(&widened, false);
    }
    result.map_err(|(message, _)| message)
}

/// Python `str.strip("\n")`: trim leading/trailing newline characters only.
fn trim_newlines(s: &str) -> String {
    s.trim_matches('\n').to_string()
}

/// The text surface of `kuna decompile`.
///
/// Exit codes: `0` on success, `1` on a run-level error (no such function, no
/// architecture, no C at all) **and on a per-function pipeline abort** — the
/// recovered shell still goes to stdout (its comment names the reason), the
/// reason goes to stderr.  `docs/cli.md` documents the contract.
pub fn run(args: &DecompileArgs) -> i32 {
    match decompile(args) {
        Ok(out) => {
            let stated = kuna_console::kuna_entryregister::file_comment(&args.assertions, &out.assertions);
            let text = if args.regions {
                format!(
                    "{stated}{}\n\n// ==== kuna regions (S7) ====\n{}\n",
                    out.c,
                    out.regions.unwrap_or_default()
                )
            } else {
                format!("{stated}{}\n", out.c)
            };
            // The pipeline verdict is reported and returned whether or not stdout
            // survived (DIV-45): a closed reader is not evidence the decompile
            // worked.  Emitting first keeps the stdout-then-stderr order.
            let written = crate::output::emit(&text);
            if let Some(interior) = &out.interior {
                eprintln!("{}", crate::interior::note(interior));
            }
            if let Some(note) = &out.past_flow {
                eprintln!("{note}");
            }
            // (kuna outlang) The Rust back-end's unrepresentable gotos, counted
            // off the rendered text: this surface drives `decomp_dbg` as a
            // subprocess, so an in-engine counter would never reach it.
            let gotos = kuna_decomp::kuna_langrust::count_unstructured_gotos(&out.c);
            decompile_all::report_unstructured_goto_sites(&[(out.name.as_str(), gotos)]);
            // A rejected assertion is reported and the run continues;
            // `--assert-strict` makes it the verdict.  A directive the PIPELINE
            // refused is the verdict either way: the C above was produced without
            // it, and nothing in the C says so.
            let rejected = decompile_all::report_rejected_assertions(&out.assertions);
            let refused = decompile_all::any_refused_assertion(&out.assertions);
            let status = match out.failure {
                Some(msg) => {
                    eprintln!("error: {msg}");
                    note_budget_flag(&msg);
                    1
                }
                None if refused => 1,
                None if args.assert_strict && rejected => 1,
                None => 0,
            };
            match written {
                Ok(()) => status,
                Err(err) => crate::output::status_after(err, status),
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            note_budget_flag(&e);
            1
        }
    }
}

/// Points a budget-stopped run at the flag that sets the budget.
fn note_budget_flag(msg: &str) {
    if msg.contains("per-function decompile budget exceeded") {
        eprintln!("note: --max-fn-seconds N sets the budget (0 disables it)");
    }
}


// --- command entry point -----------------------------------------------------

/// Entry point for `kuna decompile`: parse the command line, then render either
/// the text surface ([`run`], a `decomp_dbg` subprocess) or, with `--json`, the
/// `decompile-all` record shape for the one selected function ([`run_in_process`]).
pub fn main(argv: &[String]) -> Result<i32, String> {
    let mut binary: Option<String> = None;
    let mut target: Option<String> = None;
    let mut addr = false;
    let mut rva: Option<u64> = None;
    let mut json = false;
    let mut asm = false;
    let mut apply_rust_signatures: Option<String> = None;
    let mut bfd_target: Option<String> = None;
    let mut raw = false;
    let mut regions = false;
    let mut options: Vec<(String, String)> = Vec::new();
    // The `--option` / `--language` tokens in argv order, replayed verbatim into
    // the `--json` argument list: option precedence and the `--language auto`
    // policy are position-sensitive, so both surfaces resolve them in one parser
    // rather than in two that can disagree.
    let mut forwarded: Vec<String> = Vec::new();
    let mut saw_language = false;
    let mut mode: Option<String> = None;
    let mut kasserts: Vec<String> = Vec::new();
    let mut func_decls: Vec<crate::funcdecl::FuncDecl> = Vec::new();
    let mut assertions: Vec<kuna_console::assertions::Directive> = Vec::new();
    let mut assert_strict = false;
    let mut types: Vec<String> = Vec::new();
    let mut types_cpp: Option<String> = None;
    let mut svd: Option<String> = None;
    let mut decomp_dbg: Option<String> = None;
    let mut engine: Option<String> = None;
    let mut sleighpath: Option<String> = None;
    let mut slice: Option<String> = None;
    let mut isa: Option<ArmIsa> = None;
    let mut raw_image = false;
    let mut has_regions = false;
    let mut base: Option<u64> = None;
    let mut max_fn_memory: Option<u64> = None;
    let mut max_fn_seconds = kuna_console::project::DEFAULT_FN_BUDGET_SECONDS;
    let mut record_flag: Option<&str> = None;

    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        match a {
            "--addr" => addr = true,
            "--rva" => {
                let value = take_value(argv, &mut i, "--rva")?;
                if rva.replace(parse_cli_address(&value)?).is_some() {
                    return Err("duplicate --rva; kuna decompile takes one function".into());
                }
            }
            "--json" => json = true,
            "--asm" => {
                asm = true;
                forwarded.push(a.into());
            }
            "--apply-rust-signatures" => {
                let value = take_value(argv, &mut i, "--apply-rust-signatures")?;
                if apply_rust_signatures.replace(value).is_some() {
                    return Err("duplicate --apply-rust-signatures".into());
                }
            }
            "--no-vars" => {
                record_flag = Some("--no-vars");
                forwarded.push(a.into());
            }
            "--omit" => {
                let value = take_value(argv, &mut i, "--omit")?;
                decompile_all::Omit::default().add(&value)?;
                record_flag = Some("--omit");
                forwarded.push("--omit".into());
                forwarded.push(value);
            }
            "--tokens" => {
                record_flag = Some("--tokens");
                forwarded.push(a.into());
            }
            "--raw" => raw = true,
            "--raw-image" => raw_image = true,
            "--raw-region" => {
                has_regions = true;
                forwarded.push(a.into());
                forwarded.push(take_value(argv, &mut i, "--raw-region")?);
            }
            "--base" => base = Some(parse_cli_address(&take_value(argv, &mut i, "--base")?)?),
            "--regions" => regions = true,
            "--slice" => slice = Some(take_value(argv, &mut i, "--slice")?),
            "--isa" => {
                isa = ArmIsa::parse(&take_value(argv, &mut i, "--isa")?)?;
                forwarded.push("--isa".into());
                forwarded.push(isa.map_or("auto", ArmIsa::as_str).into());
            }
            "--target" => bfd_target = Some(take_value(argv, &mut i, "--target")?),
            "--option" => {
                options.push(crate::args::take_option(argv, &mut i)?);
                forwarded.extend(argv[i - 2..=i].iter().cloned());
            }
            "--language" => {
                let value = take_value(argv, &mut i, "--language")?;
                if let Some(lang) = decompile_all::parse_language_flag(&value)? {
                    options.push(("setlanguage".into(), lang.into()));
                }
                forwarded.push("--language".into());
                forwarded.push(value);
                saw_language = true;
            }
            "--mode" => mode = Some(take_value(argv, &mut i, "--mode")?),
            "--kassert" => kasserts.push(take_value(argv, &mut i, "--kassert")?),
            "--define-function" => {
                let value = take_value(argv, &mut i, "--define-function")?;
                func_decls.extend(crate::funcdecl::parse_flag(&value)?);
                forwarded.push("--define-function".into());
                forwarded.push(value);
            }
            "--assert" => {
                let value = take_value(argv, &mut i, "--assert")?;
                assertions.extend(crate::assertdecl::parse_flag(&value)?);
                forwarded.push("--assert".into());
                forwarded.push(value);
            }
            "--assert-strict" => {
                assert_strict = true;
                forwarded.push("--assert-strict".into());
            }
            "--types" => {
                types.push(take_value(argv, &mut i, "--types")?);
                forwarded.extend(argv[i - 1..=i].iter().cloned());
            }
            "--types-cpp" => {
                types_cpp = Some(take_value(argv, &mut i, "--types-cpp")?);
                forwarded.extend(argv[i - 1..=i].iter().cloned());
            }
            "--svd" => {
                if svd.replace(take_value(argv, &mut i, "--svd")?).is_some() {
                    return Err("only one --svd file is allowed per image".into());
                }
                forwarded.extend(argv[i - 1..=i].iter().cloned());
            }
            "--decomp-dbg" => decomp_dbg = Some(take_value(argv, &mut i, "--decomp-dbg")?),
            "--max-fn-memory" => {
                let value = take_value(argv, &mut i, "--max-fn-memory")?;
                max_fn_memory = Some(decompile_all::parse_max_fn_memory(&value)?);
                forwarded.push("--max-fn-memory".into());
                forwarded.push(value);
            }
            "--max-fn-seconds" => {
                let value = take_value(argv, &mut i, "--max-fn-seconds")?;
                max_fn_seconds = value
                    .trim()
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --max-fn-seconds value {value:?}"))?;
                forwarded.push("--max-fn-seconds".into());
                forwarded.push(value);
            }
            "--engine" => engine = Some(take_value(argv, &mut i, "--engine")?),
            "--sleighpath" => sleighpath = Some(take_value(argv, &mut i, "--sleighpath")?),
            "-h" | "--help" => {
                usage();
                return Ok(0);
            }
            "--timeout" => {
                take_value(argv, &mut i, "--timeout")?;
            }
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ => {
                if binary.is_none() {
                    binary = Some(a.to_string());
                } else if target.is_none() {
                    target = Some(a.to_string());
                } else {
                    return Err(format!("unexpected argument {a:?}"));
                }
            }
        }
        i += 1;
    }

    let (binary, target) = match (binary, target, rva) {
        (Some(b), Some(t), None) => (b, t),
        (Some(_), Some(t), Some(_)) => {
            return Err(format!("--rva selects the function, so {t:?} is one target too many"));
        }
        // (kuna, issue #1971) `--rva OFFSET` is `--addr` at the image base plus
        // OFFSET, so a caller holding RVAs from the headers needs no arithmetic.
        (Some(b), None, Some(offset)) => {
            if raw_image {
                return Err(decompile_all::RVA_RAW_IMAGE.into());
            }
            let pref = kuna_analysis::loader::macho_fat::slice_pref(slice.as_deref(), bfd_target.as_deref());
            let base = decompile_all::rva_image_base(&b, pref)?;
            let vma = decompile_all::rebase_rva(base, offset)?;
            (b, format!("{vma:#x}"))
        }
        _ => {
            return Err("decompile requires <binary> and <func> (or --rva OFFSET)".into());
        }
    };
    if apply_rust_signatures.is_some() && engine.is_some() {
        return Err("--engine is not supported with --apply-rust-signatures".into());
    }
    // Honor `--engine cpp|rust` like the Python tools: set `KUNA_ENGINE`.  In the
    // Rust-only world `rust` is already the default and `cpp` would fail to
    // resolve, but the flag is accepted (and exported) for compatibility with
    // existing invocations / the pipeline.
    if let Some(e) = &engine {
        std::env::set_var("KUNA_ENGINE", e);
    }
    addr |= looks_like_addr(&target);

    if raw_image {
        if bfd_target
            .as_deref()
            .is_none_or(|value| value.trim().is_empty())
        {
            return Err("--raw-image requires --target <SLEIGH-language-id>".into());
        }
        if base.is_none() {
            return Err("--raw-image requires --base <address>".into());
        }
        if parse_cli_address(&target).is_err() {
            return Err("--raw-image requires a numeric entry address".into());
        }
        if slice.is_some() {
            return Err("--slice does not apply to --raw-image input".into());
        }
        addr = true;
    } else if has_regions {
        return Err("--raw-region requires --raw-image".into());
    } else if base.is_some() {
        return Err("--base requires --raw-image".into());
    }

    // (kuna `calleereginputs custom`, `usercall`) The decision reads the call
    // graph the in-process driver holds, so the text surface takes it too, on
    // an image the value can act on.
    let custom = options
        .iter()
        .rev()
        .find(|(name, _)| name == "calleereginputs")
        .and_then(|(_, value)| decompile_all::custom_value(value))
        .filter(|_| decompile_all::custom_may_apply(&binary, slice.as_deref(), bfd_target.as_deref()));
    if json || asm || has_regions || apply_rust_signatures.is_some() || custom.is_some() {
        if let Some(flag) = record_flag.filter(|_| !json) {
            return Err(format!("{flag} selects --json record keys; add --json"));
        }
        // Refused, not ignored: each of these is a `decomp_dbg` transcript the
        // in-process JSON path never produces, and silently dropping half a
        // request is the failure mode `--json` exists to end.
        for (flag, requested) in [
            ("--raw", raw),
            ("--regions", regions),
            ("--kassert", !kasserts.is_empty()),
            ("--decomp-dbg", decomp_dbg.is_some()),
        ] {
            if requested {
                let request = match custom {
                    _ if apply_rust_signatures.is_some() => "--apply-rust-signatures".to_string(),
                    _ if json => "--json".to_string(),
                    _ if asm => "--asm".to_string(),
                    _ if has_regions => "--raw-region".to_string(),
                    Some(value) => format!("--option calleereginputs {value}"),
                    None => "--json".to_string(),
                };
                return Err(format!("{flag} is not supported with {request}"));
            }
        }
        return Ok(run_in_process(&SingleRequest {
            binary: &binary,
            json,
            apply_rust_signatures: apply_rust_signatures.as_deref(),
            target: &target,
            by_address: addr,
            forwarded: &forwarded,
            mode: mode.as_deref(),
            bfd_target: bfd_target.as_deref(),
            slice: slice.as_deref(),
            sleighpath: sleighpath.as_deref(),
            raw_image,
            base,
        }));
    }

    if let Some(flag) = record_flag {
        return Err(format!("{flag} selects --json record keys; add --json"));
    }
    let assertions = crate::assertdecl::with_imports(&types, types_cpp.as_deref(), svd.as_deref(), assertions)?;

    // (kuna outlang, DIV-80) The auto policy -- follow the binary when the caller
    // named no language. See `decompile_all::detected_output_language`.
    if !saw_language && crate::loadtime::explicit_output_language(&options).is_none() {
        if let Some(lang) = decompile_all::detected_output_language(&binary, &options) {
            options.push(("setlanguage".into(), lang.into()));
        }
    }

    let explicit_fast_funcdisc = options.iter().any(|(name, _)| name == "fast_funcdisc");
    // Omitted mode is the size-driven `auto` policy. Preset overrides are
    // prepended so explicit `--option` pairs remain last-write-wins in the
    // generated console script.
    options = decompile_all::mode_options_for_binary(mode.as_deref(), &binary, options)?;
    if addr && !explicit_fast_funcdisc {
        options.push(("fast_funcdisc".into(), "off".into()));
    }
    let defer_fast_funcdisc = defers_fast_funcdisc(&target, explicit_fast_funcdisc, &options);

    Ok(run(&DecompileArgs {
        binary,
        target,
        by_address: addr,
        bfd_target,
        raw,
        regions,
        options,
        defer_fast_funcdisc,
        kasserts,
        func_decls,
        assertions,
        assert_strict,
        decomp_dbg,
        sleighpath,
        slice,
        isa,
        raw_image,
        base,
        max_fn_memory,
        max_fn_seconds,
    }))
}

fn usage() {
    eprintln!(
        "usage: kuna decompile <binary> <name|0xaddr|--rva OFFSET> [--addr] [--json] [--asm] [--raw] [--regions] \\\n\
         \x20                     [--no-vars] [--omit aliases,ranges,line_mappings,variables,types] [--tokens] \\\n\
         \x20                     [--language auto|c|rust|go] [--mode auto|reliable|aggressive|fast] \\\n\
         \x20                     [--option N V].. [--deobfuscate auto|off|TECHNIQUE,..] [--mba] \\\n\
         \x20                     [--kassert ARGS].. \\\n\
         \x20                     [--define-function S[-E][=N]|@FILE].. \\\n\
         \x20                     [--assert DIRECTIVE|@FILE].. [--assert-strict] \\\n\
         \x20                     [--types FILE.h|DIR].. [--types-cpp CC] [--svd FILE] \\\n\
         \x20                     [--isa auto|arm|thumb] [--slice ARCH] [--target T] \\\n\
         \x20                     [--sleighpath D] [--decomp-dbg P] [--max-fn-memory MiB]\n\
         \x20                     [--max-fn-seconds N] [--raw-image --target T --base VMA] [--raw-region SPACE:BASE:MODE:FILE]...\n\
         \n\
         Decompile ONE function.  The target is a name, or an address with --addr\n\
         (a `0x`-prefixed target implies it); an address inside another function is\n\
         decompiled as asked, with a note naming that function.  --json emits the\n\
         decompile-all record for that one function\n\
         ({{binary,count,functions:[{{name,address,code,error,warnings,variables,..}}]}});\n\
         without it, the C text alone.  --asm puts each instruction beside that text,\n\
         as a comment above the first line of C it is behind, with a `-` if it is\n\
         behind none.  With --json, --omit KEY[,KEY].. leaves those\n\
         record collections out (aliases, ranges, line_mappings, variables -- with\n\
         stack_objects -- and types) and lists them in a top-level `omitted` array;\n\
         name and address always stay.  --no-vars skips the variable extraction\n\
         and leaves `variables` empty, as on decompile-all.  --tokens adds `tokens`,\n\
         the code as typed tokens that concatenate to it, as on decompile-all.\n\
         \n\
         --rva OFFSET takes the place of <func>: it selects the function at the\n\
         image base plus OFFSET (a PE's ImageBase, else the lowest address a\n\
         segment of the file maps), for an address the headers give as an RVA.\n\
         An address that is not mapped but is mapped with that base added is\n\
         refused with the address it meant.\n\
         \n\
         --apply-rust-signatures PATH trusts an explicit hashed Rust signature manifest;\n\
         only a complete unique profile and both-bank name/address agreement propose names.\n\
         It shares the in-process load for text and JSON and refuses byte overlays,\n\
         image-selection overrides and transcript-only controls.\n\
         \n\
         --option NAME VALUE (repeatable) flips one phase-model decision for this run;\n\
         `kuna catalog` lists them and `kuna docs options` explains the tiers.\n\
         --mode applies an option preset (`kuna modes`); omitted, `auto` picks one by\n\
         input size.  Explicit --option values win over the preset.\n\
         --deobfuscate LIST selects the deobfuscation techniques (it abbreviates\n\
         --option deobfuscate LIST): `auto`, the default, lets each act where it\n\
         detects its obfuscation; `off` shows the protected code as it is; technique\n\
         names separated by commas (`devirtualize`: VM-protected functions, `mba`\n\
         included; `mba` alone; `deflatten`: control-flow flattening, which `auto`\n\
         never removes) run on this function without waiting for their detection.\n\
         --mba (it abbreviates --option mba on) simplifies mixed boolean-arithmetic,\n\
         `(x ^ y) + (x & y) * 2` for `x + y`, whatever LIST says; by default it runs\n\
         only where LIST names `mba` or `devirtualize`, and --option mba off never.\n\
         --language selects the output language; omitted, it follows the binary.\n\
         --max-fn-memory MiB stops the decompile once the process doing it holds\n\
         more than MiB resident and the function added 64 MiB or more, and\n\
         reports that instead of being killed by the system (omitted: under a\n\
         cgroup memory cap, once it grew by the cap's margin and the cgroup\n\
         nears its cap; 0 disables).\n\
         --max-fn-seconds N stops the decompile once following its flow and\n\
         analyzing it have run N seconds and reports that, naming the pass it\n\
         was in (default 120, as with --json; 0 disables).\n\
         \n\
         --define-function <start[-end][=name] | @file> (repeatable) declares where a\n\
         function starts and ends: start names an entry discovery missed, the\n\
         exclusive end bounds its flow so it stops swallowing its neighbours.\n\
         \n\
         --assert <directive | @file> (repeatable) states a fact the engine could not\n\
         derive.  The vocabulary is function, typedef, prototype, data, data-name,\n\
         import, entry-register, keeps, param, return, name, type, format, isolate, comment, flow, jumptable, callee, callproto,\n\
         readonly, volatile, mmio-mask, bytes -- for instance `prototype login int login(char *user,char *pw)`,\n\
         `type v2 char[16]`,\n\
         `name v2 credbuf`, `readonly 0x404028+8`, `flow 0x1405 return`.\n\
         `keeps <func> <register>...` says that <func> returns with these registers as\n\
         they were, for a callee whose code does not show it.\n\
         `format <addr> hex|dec|oct|bin|char [<value>]` sets the form the constant\n\
         read at <addr> is printed in; `isolate <symbol>` keeps a local from being\n\
         merged with another.\n\
         `data-name <addr> <name>` names the data at <addr> and states no type for it.\n\
         `entry-register <func> <register> <value>` says what the register holds each\n\
         time <func> is entered; no other function is told. With * for <func> it\n\
         holds for every function that has no such value of its own.\n\
         `import <slot> <name>` says the pointer word at <slot> holds the address of\n\
         the external function <name>, so a call through it is a call to <name>.\n\
         `bytes <addr> <hex|@FILE>` overlays recovered plaintext -- what a packer\n\
         writes over itself -- onto the loaded image; the file on disk is untouched.\n\
         @FILE holds one per line with `#` comments, which is what makes an override\n\
         durable across invocations.  A directive the engine declines is reported and\n\
         the run still succeeds; --assert-strict makes it exit 1 instead.\n\
         \n\
         --types <file.h | dir> (repeatable) loads C declarations for this run: each\n\
         function declaration is the prototype of the function or import of that\n\
         name, and each struct, union, enum and typedef is defined for `type` and\n\
         `data`.  The text must be preprocessed C; --types-cpp CC runs `CC -E` over\n\
         each header first (kuna runs no preprocessor otherwise).  A declaration\n\
         that does not parse is reported with its file and line and the rest still\n\
         apply; an --assert on the same function wins over the header.\n\
         \n\
         --svd FILE maps CMSIS-SVD peripheral registers as volatile globals and\n\
         names exact bitfield masks on proven register reads in C.\n\
         \n\
         --sleighpath D and --decomp-dbg P override where this run reads the compiled\n\
         SLEIGH tree and which engine binary it drives; without them both are found\n\
         beside this executable (see `kuna docs cli`, and KUNA_SPECS/KUNA_DECOMP_DBG).\n\
         \n\
         Whole-binary runs are `kuna decompile-all` / `kuna functions`."
    );
}

// --- the shared one-function in-process surface ------------------------------

/// The shared in-process request: output form, selection, and every
/// flag `decompile-all` also understands.
struct SingleRequest<'a> {
    binary: &'a str,
    json: bool,
    apply_rust_signatures: Option<&'a str>,
    target: &'a str,
    by_address: bool,
    /// The `--option` / `--language` tokens, in argv order.
    forwarded: &'a [String],
    mode: Option<&'a str>,
    bfd_target: Option<&'a str>,
    slice: Option<&'a str>,
    sleighpath: Option<&'a str>,
    raw_image: bool,
    base: Option<u64>,
}

/// `kuna decompile --json`: `decompile-all`'s in-process load narrowed to the one
/// selected function, emitted through `decompile-all`'s own serializer.
///
/// The selection is expressed as a `decompile-all` argument list and re-parsed by
/// [`decompile_all::parse_args`] on purpose: the mode presets, the `--language`
/// auto policy, option precedence, the address-selection `fast_funcdisc` default
/// and the per-function watchdog budget then all resolve exactly once, in the
/// parser that owns them, instead of being re-derived here where they would
/// drift.
fn run_in_process(req: &SingleRequest) -> i32 {
    let mut argv: Vec<String> = vec![req.binary.to_string()];
    if req.json {
        argv.push("--json".into());
    }
    if let Some(path) = req.apply_rust_signatures {
        argv.extend(["--apply-rust-signatures".into(), path.into()]);
    }
    if req.by_address {
        argv.push("--addr".into());
        argv.push(if looks_like_addr(req.target) {
            req.target.to_string()
        } else {
            format!("0x{}", req.target)
        });
    } else {
        argv.push("--functions".into());
        argv.push(if req.target.starts_with('@') {
            format!("@{}", req.target)
        } else {
            req.target.to_string()
        });
    }
    if req.raw_image {
        argv.push("--raw-image".into());
        argv.push("--base".into());
        argv.push(format!("0x{:x}", req.base.expect("raw parser requires --base")));
    }
    argv.extend(req.forwarded.iter().cloned());
    for (flag, value) in [
        ("--mode", req.mode),
        ("--target", req.bfd_target),
        ("--slice", req.slice),
        ("--sleighpath", req.sleighpath),
    ] {
        if let Some(value) = value {
            argv.push(flag.into());
            argv.push(value.to_string());
        }
    }

    let command = if req.apply_rust_signatures.is_some() { "decompile" } else { "decompile-all" };
    let args = match decompile_all::parse_args(&argv, command) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };
    // stdout carries a document either way: a caller that asked for JSON gets
    // JSON, with the reason in the run-level `error`, rather than an empty stream
    // it has to reconcile against a prose stderr line — the missing error channel
    // is half of why this flag exists. The verdict follows the document, matching
    // `run`'s stdout-then-stderr ordering.
    let (text, failure) = match decompile_one(&args, req.target) {
        Ok(answered) => answered,
        Err((message, declared)) => (
            if req.json { decompile_all::render_result_json(
                &args.binary,
                &[],
                &args.options,
                Some(&message),
                &[],
                &Default::default(),
                &declared,
                args.omit,
            ) } else { String::new() },
            Some(message),
        ),
    };
    let status = crate::output::emit_with_status(&text, i32::from(failure.is_some()));
    if let Some(message) = failure {
        eprintln!("error: {message}");
    }
    status
}

/// Load once, resolve the one selected function, decompile it, and render the
/// requested text or JSON document.
///
/// Returns the rendered text plus the failure the caller reports on stderr and exits
/// `1` on. A function whose pipeline aborted is a failed run here — `decompile`
/// was asked about exactly that function — so `--json` cannot turn the text
/// surface's non-zero verdict into a success; the reason is in the document too,
/// as the record's `error` and as the run-level one. A failure keeps the
/// declarations' notes for the document that reports it.
fn decompile_one(
    args: &AllArgs,
    target: &str,
) -> Result<(String, Option<String>), (String, crate::funcdecl::Declared)> {
    let mut prog = decompile_all::load_program(args, DriverDefaults::Decompile)
        .map_err(|message| (message, Default::default()))?;
    let declared = crate::funcdecl::Declared::of(&prog);
    let targets = decompile_all::resolve_targets(&prog, args)
        .map_err(|message| (message, declared.clone()))?;
    let interior = crate::interior::selections(&prog, args, &targets);
    if targets.is_empty() {
        // Two different answers, and the caller acts on the difference: a binary
        // that yielded NOTHING is the whole-binary discovery failure (which names
        // a packer when it can see one), while a binary that yielded functions
        // but not this one is the text surface's "no function <name>".
        let message = if prog.function_entries_executable().is_empty() {
            decompile_all::zero_discovery_error(&args.binary)
                .unwrap_or_else(|| format!("no function {target:?} in {}", args.binary))
        } else {
            let hint = prog
                .resolve_entry(&kuna_console::engine::EntrySelector::Name(target.to_string()))
                .err()
                .and_then(|error| decompile_all::name_miss_hint(&error))
                .unwrap_or_else(|| "for a stripped binary pass an address with --addr".to_string());
            format!("no function {target:?} in {}; {hint}", args.binary)
        };
        return Err((message, declared));
    }

    let mut funcs = decompile_all::decompile_selected(&mut prog, args, targets, false, true);
    let assertions = prog.assertion_outcomes();
    let mut failure = funcs.iter().find_map(|f| {
        f.error.as_ref().map(|reason| {
            format!("decompilation failed for {} in {}: {reason}", f.name, args.binary)
        })
    });
    decompile_all::report_unstructured_gotos(&funcs);
    if args.asm {
        crate::decompile_asm::beside(&prog, &mut funcs);
    }
    // A rejected assertion is reported and the run continues; `--assert-strict`
    // makes it the run's verdict (see `report_rejected_assertions`).
    let rejected = decompile_all::report_rejected_assertions(&assertions);
    // A directive the pipeline refused is the run's verdict AND belongs in the
    // document: the caller asked for a decompile under that directive and did not
    // get one, so the run-level `error` says so rather than leaving `assertions[]`
    // as the only place a reader could notice.
    if failure.is_none() && decompile_all::any_refused_assertion(&assertions) {
        failure = Some(format!("--assert directive refused by the pipeline in {}", args.binary));
    }
    let text = if args.json { decompile_all::render_result_json(
        &args.binary,
        &funcs,
        &args.options,
        failure.as_deref(),
        &assertions,
        &interior,
        &declared,
        args.omit,
    ) } else {
        let stated = kuna_console::kuna_entryregister::program_comment(&prog);
        stated + &funcs.iter().filter_map(|function| function.code.as_deref()).map(|code| {
            if code.ends_with('\n') { code.to_string() } else { format!("{code}\n") }
        }).collect::<String>()
    };
    if failure.is_none() && args.assert_strict && rejected {
        failure = Some(format!("--assert directive rejected in {}", args.binary));
    }
    Ok((text, failure))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_register_decision_repeats_the_drive_and_what_it_prints() {
        let drive = "decompile\nopenfile write /tmp/o\nprint C\nclosefile\n";
        let script = format!("load file x\nload addr 0x10\n{drive}quit\n");
        assert_eq!(
            super::script::decide_registers(&script),
            format!(
                "load file x\nload addr 0x10\n{drive}registers decide 3\n{drive}registers decide 2\n{drive}\
                 registers decide 1\n{drive}quit\n"
            )
        );
    }

    /// A directive is stated again for each drive, and its outcome is the one of
    /// the drive whose text is printed.
    #[test]
    fn a_register_decision_restates_the_directives() {
        let drive = "load addr 0x10\ndecompile\nrename v1 total\ndecompile\nopenfile write /tmp/o\nprint C\nclosefile\n";
        let script = super::script::decide_registers(&format!("load file x\n{drive}quit\n"));
        assert_eq!(
            script,
            format!("load file x\n{drive}registers decide 3\n{drive}registers decide 2\n{drive}registers decide 1\n{drive}quit\n")
        );
        let directives = [crate::assertdecl::parse_one("name v1 total").expect("parses")];
        let transcript = "[decomp]> load file x\n[decomp]> load addr 0x10\n[decomp]> decompile\n\
            [decomp]> rename v1 total\nExecution error: No symbol named: v1\n[decomp]> decompile\n\
            [decomp]> registers decide 3\n[decomp]> load addr 0x10\n[decomp]> decompile\n\
            [decomp]> rename v1 total\n[decomp]> decompile\n";
        let report = |out: &str| super::assertion_outcomes(out, &directives, None)[0].status;
        assert_eq!(report(transcript), "rejected");
        assert_eq!(report(&super::script::last_drive_transcript(transcript)), "applied");
    }

    #[test]
    fn engine_panic_is_read_off_stderr() {
        let stderr = "note\n\nthread 'main' (7) panicked at crates/x/src/y.rs:885:9:\nattempt to shift left with overflow\nstack backtrace:\n";
        assert_eq!(
            super::engine_panic(stderr).as_deref(),
            Some("crates/x/src/y.rs:885:9 attempt to shift left with overflow")
        );
        assert_eq!(super::engine_panic("Decompilation complete\n"), None);
    }

    #[test]
    fn temporary_output_paths_have_independent_owned_lifetimes() {
        let first = super::temp_path("kuna_c_test_", ".c").unwrap();
        let second = super::temp_path("kuna_c_test_", ".c").unwrap();
        let first_path = first.to_path_buf();
        let second_path = second.to_path_buf();
        assert_ne!(first_path, second_path);
        assert_eq!(first.extension().unwrap(), "c");
        assert_eq!(std::fs::read(&first).unwrap(), b"");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&first).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::write(&first, b"rendered C").unwrap();
        assert_eq!(std::fs::read(&first).unwrap(), b"rendered C");
        drop(first);
        assert!(!first_path.exists());
        assert!(second_path.exists());
        drop(second);
        assert!(!second_path.exists());
    }

    #[test]
    fn temporary_output_path_is_removed_on_unwind() {
        let output = super::temp_path("kuna_regions_test_", ".txt").unwrap();
        let path = output.to_path_buf();
        let result = std::panic::catch_unwind(move || {
            let _output = output;
            panic!("test output cleanup");
        });
        assert!(result.is_err());
        assert!(!path.exists());
    }

    use super::{
        arch_failure_reason, check_errors, command_failure,
        decompile_all, decompile_command_failure, decompiling_name, find_pipeline_failure,
        is_unknown_function, option_failure, pipeline_refusal, read_symbols_failure,
        reject_unquotable,
    };
    use std::borrow::Cow;

    /// What `decompile_all::driver_default_options` yields for the FIRST attempt
    /// on every architecture: the DIV-120 instruction-budget policy and the
    /// DIV-15 Listing, neither of which touches the entry set.
    const LISTING: &[(&str, &str)] =
        &[("errortoomanyinstructions", "off"), ("listing", "on")];

    /// The DIV-20/DIV-68 non-x86-64 bundle, held back for the retry.
    const WIDENED: &[(&str, &str)] = &[
        ("errortoomanyinstructions", "off"),
        ("listing", "on"),
        ("funcstart_patterns", "on"),
        ("aif", "on"),
    ];
    use std::path::Path;
    use super::script::console_path;

    fn script_args(binary: &str, target: &str) -> super::DecompileArgs {
        super::DecompileArgs {
            binary: binary.into(),
            target: target.into(),
            by_address: false,
            bfd_target: None,
            raw: false,
            regions: false,
            options: Vec::new(),
            defer_fast_funcdisc: false,
            kasserts: Vec::new(),
            func_decls: Vec::new(),
            assertions: Vec::new(),
            assert_strict: false,
            decomp_dbg: None,
            sleighpath: None,
            slice: None,
            isa: None,
            raw_image: false,
            base: None,
            max_fn_memory: Some(0),
            max_fn_seconds: 0,
        }
    }

    fn build_script(
        args: &super::DecompileArgs,
        out_path: &Path,
        injected: &[(&'static str, &'static str)],
        regions_path: Option<&Path>,
    ) -> String {
        super::build_script_for_input(
            args,
            &args.binary,
            args.by_address,
            out_path,
            injected,
            false,
            regions_path,
        )
    }

    /// A real name defers a preset's discovery walk; a placeholder spelling or an
    /// explicit `--option fast_funcdisc` keeps it.
    #[test]
    fn only_a_real_name_defers_fast_funcdisc() {
        let on = [("fast_funcdisc".to_string(), "on".to_string())];
        let defers = |target, explicit| super::defers_fast_funcdisc(target, explicit, &on);
        assert!(defers("main", false));
        assert!(defers("sub_main", false));
        assert!(defers("ns::Foo::bar", false));
        assert!(!defers("main", true));
        for placeholder in ["sub_401280", "FUN_00401280", "func_0x00401280", "sub_ABCDEF"] {
            assert!(!defers(placeholder, false), "{placeholder}");
        }
    }

    /// With no preset walk to skip (`reliable`), nothing is deferred, so a name
    /// miss runs the engine once rather than twice.
    #[test]
    fn nothing_defers_without_a_preset_walk() {
        let off = [
            ("fast_funcdisc".to_string(), "on".to_string()),
            ("fast_funcdisc".to_string(), "off".to_string()),
        ];
        assert!(!super::defers_fast_funcdisc("main", false, &[]));
        assert!(!super::defers_fast_funcdisc("main", false, &off));
    }

    /// The deferred `off` follows the preset's `on`, so it wins for that attempt.
    #[test]
    fn deferred_fast_funcdisc_outranks_the_preset() {
        let mut args = script_args("/x/a.out", "main");
        args.options = vec![("fast_funcdisc".into(), "on".into())];
        let out = Path::new("/tmp/kuna_c_x.c");
        let script = |defer| {
            super::build_script_for_input(&args, &args.binary, false, out, LISTING, defer, None)
        };
        let last = |text: String| {
            text.lines().filter(|l| l.starts_with("option fast_funcdisc")).last().map(str::to_owned)
        };
        assert_eq!(last(script(true)).as_deref(), Some("option fast_funcdisc off"));
        assert_eq!(last(script(false)).as_deref(), Some("option fast_funcdisc on"));
    }

    /// Recorded `decomp_dbg` transcript: the empty-scope load failure (DIV-88),
    /// as the console reported it before the degenerate component was skipped.
    const EMPTY_SCOPE: &str = "\
[decomp]> load file /x/hostile_scope_x86_64
Non-global scope has empty name
Could not create architecture
[decomp]> option listing on
Execution error: No load image present
[decomp]> read symbols
Execution error: No load image present
[decomp]> quit
";

    /// Recorded transcript: `-s /nonexistent`, i.e. a SPECS problem the generic
    /// wording misdiagnoses as a problem with the binary.
    const MISSING_SLA: &str = "\
[decomp]> load file /x/a.out
No sleigh specification for x86:LE:64:default
Could not create architecture
[decomp]> quit
";

    /// Recorded transcript: 200 bytes of junk, i.e. neither an object format nor
    /// a `<binaryimage>` document.
    const JUNK_MAGIC: &str = "\
[decomp]> load file /x/junk.bin
syntax error
Could not create architecture
[decomp]> quit
";

    /// Recorded transcript: an ELF whose `st_size` overflows the type factory's
    /// domain.  The commit fails, the console keeps going, and `print C` renders
    /// C with every debug fact stripped (GH-339's silent half).
    const COMMIT_FAILED: &str = "\
[decomp]> load file /x/sz.elf
/x/sz.elf successfully loaded: x86:LE:64:default:gcc
[decomp]> option listing on
Listing/xref disassembly tier turned on
[decomp]> read symbols
Execution error: g_a symbol created with zero size type
[decomp]> load function main
[decomp]> decompile
Clearing old decompilation
Decompiling main
Decompilation complete
[decomp]> quit
";

    /// Recorded transcript: `--option realtypes zzz` on a healthy load. The
    /// console refuses the VALUE, says so, and carries on to print C.
    const BAD_OPTION_VALUE: &str = "\
[decomp]> load file /x/fmt
/x/fmt successfully loaded: x86:LE:64:default:gcc
[decomp]> option realtypes zzz
Execution error: Must specify toggle value, on/off
[decomp]> read symbols
[decomp]> load addr 0x26a0
[decomp]> decompile
Clearing old decompilation
Decompiling sub_26a0
Decompilation complete
[decomp]> quit
";

    #[test]
    fn recovers_the_real_load_failure_reason() {
        assert_eq!(
            arch_failure_reason(EMPTY_SCOPE).as_deref(),
            Some("Non-global scope has empty name")
        );
        assert_eq!(
            arch_failure_reason(MISSING_SLA).as_deref(),
            Some("No sleigh specification for x86:LE:64:default")
        );
        assert_eq!(arch_failure_reason(JUNK_MAGIC).as_deref(), Some("syntax error"));
    }

    /// The recovered reason is reported in the in-process surfaces' wording
    /// (`decompile_all.rs (load_program)`), so all four commands agree.
    #[test]
    fn load_failure_matches_the_in_process_wording() {
        assert_eq!(
            check_errors(EMPTY_SCOPE, "main", "/x/hostile_scope_x86_64", false, true).as_deref(),
            Some(
                "could not build an architecture for /x/hostile_scope_x86_64: \
                 Non-global scope has empty name"
            )
        );
    }

    /// No reason printed: the generic wording is the fallback, not the default.
    #[test]
    fn a_bare_trigger_keeps_the_generic_wording() {
        let out = "Could not create architecture\n";
        assert_eq!(arch_failure_reason(out), None);
        assert_eq!(
            check_errors(out, "main", "/x/a.out", false, true).as_deref(),
            Some("could not build an architecture for /x/a.out (unsupported/!recognized binary)")
        );
    }

    /// The command echo is not a reason: a prompt-prefixed previous line means
    /// the console printed nothing between `load file` and the trigger.
    #[test]
    fn the_command_echo_is_not_mistaken_for_a_reason() {
        let out = "[decomp]> load file /x/a.out\nCould not create architecture\n[decomp]> quit\n";
        assert_eq!(arch_failure_reason(out), None);
        assert!(
            check_errors(out, "main", "/x/a.out", false, true)
                .expect("still an error")
                .ends_with("(unsupported/!recognized binary)")
        );
    }

    /// GH-339's silent half: the analysis commit failed, so the C that follows
    /// is degraded.  Reported in `decompile_all.rs (load_program)`'s wording.
    #[test]
    fn reports_the_analysis_commit_failure() {
        assert_eq!(
            read_symbols_failure(COMMIT_FAILED).as_deref(),
            Some("g_a symbol created with zero size type")
        );
        assert_eq!(
            check_errors(COMMIT_FAILED, "main", "/x/sz.elf", false, true).as_deref(),
            Some("read symbols (analysis commit) failed: g_a symbol created with zero size type")
        );
    }

    /// A diagnostic belonging to another command is not reported as the commit
    /// failure, and a failed `load file` is diagnosed by its own arm — not by
    /// the `No load image present` every later command then echoes.
    #[test]
    fn a_diagnostic_is_attributed_to_its_own_command() {
        let other = "\
[decomp]> read symbols
[decomp]> load function nosuch
Execution error: Unknown function name: nosuch
[decomp]> quit
";
        assert_eq!(read_symbols_failure(other), None);
        assert!(
            check_errors(EMPTY_SCOPE, "main", "/x/hostile_scope_x86_64", false, true)
                .expect("still an error")
                .starts_with("could not build an architecture"),
            "the load failure wins over the No-load-image consequence"
        );
    }

    /// A refused `--option` VALUE is a failed run, not a silent one: the option
    /// never took, so the C that follows is the default decompilation. The
    /// wording is `decompile_all.rs (apply_one_option)`'s, so both surfaces
    /// answer one bad pair the same way.
    #[test]
    fn reports_a_refused_option_value() {
        assert_eq!(
            option_failure(BAD_OPTION_VALUE).as_deref(),
            Some("option realtypes: Must specify toggle value, on/off")
        );
        assert_eq!(
            check_errors(BAD_OPTION_VALUE, "0x26a0", "/x/fmt", true, true).as_deref(),
            Some("option realtypes: Must specify toggle value, on/off")
        );
    }

    /// Every refusal `set_kuna_option` and `OptionDatabase::set` can raise
    /// arrives under one of the console's diagnostic prefixes and names its own
    /// option, whatever the value grammar was.
    #[test]
    fn reports_each_option_value_grammar() {
        // The last row echoes no name at all, so there is nothing to attribute
        // the diagnostic to and the arm declines.
        for (line, diagnostic, expected) in [
            (
                "option namestyle zzz",
                "Execution error: namestyle must be \"angr\" or \"ghidra\"",
                Some("option namestyle: namestyle must be \"angr\" or \"ghidra\""),
            ),
            (
                "option splitdatatype off",
                "Execution error: Unknown data-type split option: off",
                Some("option splitdatatype: Unknown data-type split option: off"),
            ),
            (
                "option jumptablemax x",
                "Execution error: Must specify integer maximum",
                Some("option jumptablemax: Must specify integer maximum"),
            ),
            ("option", "Command parsing error: Missing option name", None),
        ] {
            let out = format!(
                "[decomp]> load file /x/a.out\n[decomp]> {line}\n{diagnostic}\n[decomp]> quit\n"
            );
            assert_eq!(option_failure(&out).as_deref(), expected, "{line}");
        }
    }

    /// The option arm sits behind the architecture arm: a dead image makes every
    /// later `option` line answer `No load image present`, which is the load
    /// failure's consequence and not a bad value.
    #[test]
    fn a_dead_image_is_not_reported_as_a_bad_option() {
        assert_eq!(
            option_failure(EMPTY_SCOPE).as_deref(),
            Some("option listing: No load image present"),
            "the transcript does say it"
        );
        assert!(
            check_errors(EMPTY_SCOPE, "main", "/x/hostile_scope_x86_64", false, true)
                .expect("still an error")
                .starts_with("could not build an architecture"),
            "but the load failure is the reason"
        );
    }

    /// An accepted option is not a failure, and a diagnostic raised by a later
    /// command is not attributed to the option that preceded it.
    #[test]
    fn an_accepted_option_reports_nothing() {
        assert_eq!(option_failure(COMMIT_FAILED), None);
        let later = "\
[decomp]> option listing on
Listing/xref disassembly tier turned on
[decomp]> load function nosuch
Execution error: Unknown function name: nosuch
[decomp]> quit
";
        assert_eq!(option_failure(later), None);
    }

    /// A healthy transcript is untouched by every recovery.
    #[test]
    fn a_clean_transcript_reports_nothing() {
        let out = "\
[decomp]> load file /x/a.out
/x/a.out successfully loaded: x86:LE:64:default:gcc
[decomp]> read symbols
[decomp]> decompile
Decompilation complete
[decomp]> quit
";
        assert_eq!(read_symbols_failure(out), None);
        assert_eq!(arch_failure_reason(out), None);
        assert_eq!(option_failure(out), None);
        assert_eq!(check_errors(out, "main", "/x/a.out", false, true), None);
    }

    /// The real console transcript shape (`decomp_dbg` echoes the prompt, then
    /// the command's output lines).
    #[test]
    fn finds_the_console_abort_notice() {
        let out = "[decomp]> decompile\nClearing old decompilation\nDecompiling sub_3994\n\
                   Skipping sub_3994: decompile pipeline reached an un-ported seam (LOSS-131): \
                   called `Option::unwrap()` on a `None` value\n[decomp]> print C\n";
        let (func, reason) = find_pipeline_failure(out).expect("the notice is recognized");
        assert_eq!(func, "sub_3994");
        assert!(reason.contains("LOSS-131"), "{reason}");
        assert!(reason.contains("Option::unwrap()"), "the real panic text survives: {reason}");
    }

    /// A prompt sharing the line with the notice is still recognized.
    #[test]
    fn finds_a_prompt_prefixed_notice() {
        let out = "[decomp]> Skipping main: boom\n";
        assert_eq!(
            find_pipeline_failure(out),
            Some(("main".to_string(), "boom".to_string()))
        );
    }

    /// A clean run reports no failure — the exit code stays 0.
    #[test]
    fn clean_transcript_has_no_failure() {
        let out = "[decomp]> decompile\nDecompiling main\nDecompilation complete\n";
        assert_eq!(find_pipeline_failure(out), None);
    }

    /// The C body mentioning the word must not be mistaken for the notice (only
    /// a line that *starts* with it counts, and the C never reaches this text).
    #[test]
    fn body_text_is_not_a_failure() {
        let out = "[decomp]> print C\n  /* Skipping is fine here */\n";
        assert_eq!(find_pipeline_failure(out), None);
    }

    /// The console's OTHER per-function abort: `decompile` raised instead of
    /// degrading into the swallowed `Skipping` notice.  It leaves the same
    /// brace-matched shell behind, so a text-surface caller that reads only stdout
    /// cannot tell it from a genuinely empty function -- and this surface used to
    /// answer it with exit 0 and an empty stderr while `--json`, driving the same
    /// engine in process, exited 1 (`docs/re-needs/rejected-flow-override-exits.md`).
    #[test]
    fn finds_a_raised_decompile_abort() {
        let out = "[decomp]> decompile\nClearing old decompilation\nDecompiling sub_100054\n\
                   Execution error: Could not apply flowoverride\n[decomp]> print C\n";
        assert_eq!(find_pipeline_failure(out), None, "it is not the Skipping notice");
        assert_eq!(
            decompile_command_failure(out).as_deref(),
            Some("Could not apply flowoverride")
        );
        assert_eq!(decompiling_name(out).as_deref(), Some("sub_100054"));
    }

    /// A clean `decompile` raises nothing, and a transcript that never reached the
    /// command is not reported as one that failed it.
    #[test]
    fn a_clean_or_unreached_decompile_is_not_an_abort() {
        let clean = "[decomp]> decompile\nDecompiling main\nDecompilation complete\n";
        assert_eq!(decompile_command_failure(clean), None);
        assert_eq!(decompile_command_failure("[decomp]> quit\n"), None);
    }

    /// A DEFERRED directive -- `override flow`, applied at flow time and not when
    /// the command runs -- is refused under the `decompile` that discovered it, not
    /// under its own echo.  `command_failure` therefore sees a clean command and the
    /// ledger said `applied` for an override the engine had just thrown out.
    #[test]
    fn a_deferred_directive_refusal_is_paired_back_to_its_command() {
        let out = "[decomp]> override flow 0x101dfb branch\nSuccessfully added override\n\
                   [decomp]> decompile\nDecompiling sub_100054\n\
                   Rejected override flow 0x101dfb branch: Could not apply flowoverride\n\
                   Decompilation complete\n";
        assert_eq!(command_failure(out, "override flow 0x101dfb branch"), None);
        assert_eq!(
            pipeline_refusal(out, "override flow 0x101dfb branch").as_deref(),
            Some("Could not apply flowoverride")
        );
        // A different override in the same run is untouched.
        assert_eq!(pipeline_refusal(out, "override flow 0x1405 call"), None);
    }

    /// A path without whitespace is emitted exactly as before — the corpus
    /// transcripts and any older `decomp_dbg` behind `--decomp-dbg` depend on
    /// the script staying byte-identical for every path that works today.
    #[test]
    fn console_path_leaves_ordinary_paths_alone() {
        assert_eq!(console_path("/home/u/a.out"), "/home/u/a.out");
        assert_eq!(console_path("./a.out"), "./a.out");
        assert_eq!(console_path(r"C:\Users\u\a.out"), r"C:\Users\u\a.out");

        // Not merely equal — untouched. The borrow is the contract: a path that
        // needs no quoting is passed through, never rebuilt.
        assert!(matches!(console_path("/home/u/a.out"), Cow::Borrowed(_)));
        assert!(matches!(console_path("/home/u/test dir/a.out"), Cow::Owned(_)));
    }

    /// A path with a space is quoted, with `\` and `"` escaped so the console's
    /// `read_filename` recovers the original bytes.
    #[test]
    fn console_path_quotes_whitespace() {
        assert_eq!(console_path("/home/u/test dir/a.out"), "\"/home/u/test dir/a.out\"");
        assert_eq!(console_path("/a\tb/c.out"), "\"/a\tb/c.out\"");
        assert_eq!(
            console_path(r"C:\Users\John Doe\a.out"),
            r#""C:\\Users\\John Doe\\a.out""#
        );
        assert_eq!(console_path("/odd \"name\"/a.out"), r#""/odd \"name\"/a.out""#);
    }

    /// The declarations land AFTER `read symbols` and BEFORE the load: the commit
    /// is what discovery writes, and the load is what reads the declared extent.
    #[test]
    fn build_script_declares_boundaries_between_read_symbols_and_the_load() {
        let decls = crate::funcdecl::parse_flag("0x1400-0x1480=decrypt").expect("parses");
        let script = build_script(
            &super::DecompileArgs {
                by_address: true,
                func_decls: decls.clone(),
                ..script_args("/tmp/a.out", "0x1400")
            },
            Path::new("/tmp/kuna.c"),
            LISTING,
            None,
        );
        let line = |needle: &str| {
            script
                .lines()
                .position(|l| l == needle)
                .unwrap_or_else(|| panic!("{needle:?} missing from:\n{script}"))
        };
        assert!(
            line("read symbols") < line("function bounds 0x1400 0x1480 as decrypt")
                && line("function bounds 0x1400 0x1480 as decrypt") < line("load addr 0x1400"),
            "wrong order in:\n{script}"
        );
    }

    /// A by-address run installs a symbol at the entry it points at, before the
    /// directives that name it: `load addr` alone installs no `FunctionSymbol`, so
    /// `prototype 0x…` for the very address being decompiled was rejected.
    #[test]
    fn build_script_symbols_the_entry_a_by_address_run_selected() {
        let directives =
            vec![
                crate::assertdecl::parse_one("prototype 0x401571 void decrypt(unsigned int key)")
                    .expect("parses"),
            ];
        let script = build_script(
            &super::DecompileArgs {
                by_address: true,
                assertions: directives.clone(),
                ..script_args("/tmp/a.out", "0x401571")
            },
            Path::new("/tmp/kuna.c"),
            LISTING,
            None,
        );
        let line = |needle: &str| {
            script
                .lines()
                .position(|l| l == needle)
                .unwrap_or_else(|| panic!("{needle:?} missing from:\n{script}"))
        };
        assert!(
            line("read symbols") < line("function symbol 0x401571")
                && line("function symbol 0x401571")
                    < line("map prototype 0x401571 void decrypt(unsigned int key);"),
            "wrong order in:\n{script}"
        );
    }

    /// A bare hex target under `--addr` takes the same symbol install, and a NAMED
    /// selection takes none — the name path resolves through the symbol table
    /// that already has the entry.
    #[test]
    fn only_an_addressed_selection_gets_an_implicit_symbol() {
        let script = |target: &str, by_address: bool| {
            build_script(
                &super::DecompileArgs {
                    by_address,
                    ..script_args("/tmp/a.out", target)
                },
                Path::new("/tmp/kuna.c"),
                LISTING,
                None,
            )
        };
        assert!(script("401571", true).contains("\nfunction symbol 0x401571\n"));
        assert!(!script("authenticate", false).contains("function symbol"));
        // An object-file coordinate is not a VMA, so there is nothing to declare.
        assert!(!script(".text+0x10", true).contains("function symbol"));
    }

    /// A caller who declared the same start keeps the extent they declared: a
    /// second, bare declaration of that entry would clear it back to unbounded.
    #[test]
    fn a_declared_start_is_not_re_declared_without_its_extent() {
        let decls = crate::funcdecl::parse_flag("0x1400-0x1480=decrypt").expect("parses");
        let script = build_script(
            &super::DecompileArgs {
                by_address: true,
                func_decls: decls.clone(),
                ..script_args("/tmp/a.out", "0x1400")
            },
            Path::new("/tmp/kuna.c"),
            LISTING,
            None,
        );
        assert_eq!(
            script
                .lines()
                .filter(|l| l.starts_with("function bounds"))
                .count(),
            1,
            "the declared extent was re-declared away:\n{script}"
        );
    }

    /// The assertion slots, which are forced rather than stylistic: a parsed
    /// prototype must precede the load, a `map param` needs the loaded function,
    /// and a `rename` of a LOCAL needs a function that has already been
    /// decompiled — before that the console answers `No symbol named: v2`, which
    /// is exactly the bug that makes `--kassert p9 naming-policy` inert today.
    #[test]
    fn build_script_puts_each_assertion_in_its_own_slot() {
        let directives: Vec<_> = [
            "prototype authenticate int4 authenticate(char *u)",
            "param 0 RDI char *u",
            "name v2 credbuf",
        ]
        .iter()
        .map(|spec| crate::assertdecl::parse_one(spec).expect("parses"))
        .collect();
        let script = build_script(
            &super::DecompileArgs {
                assertions: directives.clone(),
                ..script_args("/tmp/a.out", "authenticate")
            },
            Path::new("/tmp/kuna.c"),
            LISTING,
            None,
        );
        let line = |needle: &str| {
            script
                .lines()
                .position(|l| l == needle)
                .unwrap_or_else(|| panic!("{needle:?} missing from:\n{script}"))
        };
        assert!(line("read symbols") < line("map prototype authenticate int4 authenticate(char *u);"));
        assert!(
            line("map prototype authenticate int4 authenticate(char *u);")
                < line("load function authenticate")
        );
        assert!(line("load function authenticate") < line("map param 0 %RDI char *u"));
        assert!(line("map param 0 %RDI char *u") < line("decompile"));
        assert!(line("decompile") < line("rename v2 credbuf"));
        // The symbol-scoped directive forces a SECOND decompile after it.
        assert_eq!(
            script.lines().filter(|l| *l == "decompile").count(),
            2,
            "a symbol-scoped directive needs a second pass:\n{script}"
        );
        assert!(line("rename v2 credbuf") < script.lines().count());
    }

    /// Without a symbol-scoped directive there is no second `decompile`, so an
    /// assertion an agent passes never doubles the cost of a run that does not
    /// need it.
    #[test]
    fn build_script_emits_one_decompile_without_a_symbol_scoped_assertion() {
        let directives = vec![crate::assertdecl::parse_one("data 0x601048 char *pw").expect("parses")];
        let script = build_script(
            &super::DecompileArgs {
                assertions: directives.clone(),
                ..script_args("/tmp/a.out", "main")
            },
            Path::new("/tmp/kuna.c"),
            LISTING,
            None,
        );
        assert_eq!(
            script.lines().filter(|l| *l == "decompile").count(),
            1,
            "{script}"
        );
        assert!(script.contains("map address 0x601048 char *pw"), "{script}");
    }

    /// The transcript reader is what gives the human surface a report at all: a
    /// console diagnostic under a directive's echo is that directive's rejection,
    /// and a clean echo is an application.
    #[test]
    fn assertion_outcomes_read_the_console_diagnostic_under_each_echo() {
        let directives: Vec<_> = ["name v2 credbuf", "type v9 char[4]"]
            .iter()
            .map(|spec| crate::assertdecl::parse_one(spec).expect("parses"))
            .collect();
        let transcript = "\
[decomp]> decompile
Decompiling authenticate
[decomp]> rename v2 credbuf
[decomp]> retype v9 char[4]
Execution error: No symbol named: v9
[decomp]> decompile
";
        let report = super::assertion_outcomes(transcript, &directives, Some("authenticate"));
        assert_eq!(report[0].status, "applied");
        assert_eq!(report[1].status, "rejected");
        assert_eq!(report[1].detail.as_deref(), Some("No symbol named: v9"));
    }

    /// Two `callproto` directives for one call: the console keeps the later
    /// prototype, so the earlier is rejected rather than reported applied. A later
    /// one the console refused replaces nothing.
    #[test]
    fn a_restated_call_prototype_rejects_the_earlier_one() {
        let parse = |specs: &[&str]| -> Vec<_> {
            specs.iter().map(|spec| crate::assertdecl::parse_one(spec).expect("parses")).collect()
        };
        let directives =
            parse(&["callproto 0x13b0 void f(char *)", "callproto report::0x13b0 void g(char *, int)"]);
        let transcript = "\
[decomp]> override prototype 0x13b0 void f(char *);
Successfully added override
[decomp]> override prototype 0x13b0 void g(char *, int);
Successfully added override
";
        let report = super::assertion_outcomes(transcript, &directives, Some("report"));
        assert_eq!(report[0].status, "rejected");
        assert!(report[0].detail.as_deref().unwrap_or_default().contains("later callproto"));
        assert_eq!(report[1].status, "applied");
        let directives = parse(&["callproto 0x13b0 void f(char *)", "callproto 0x13b0 void g(nosuch)"]);
        let transcript = "\
[decomp]> override prototype 0x13b0 void f(char *);
Successfully added override
[decomp]> override prototype 0x13b0 void g(nosuch);
Execution error: Syntax error
";
        let report = super::assertion_outcomes(transcript, &directives, Some("report"));
        assert_eq!(report[0].status, "applied");
        assert_eq!(report[1].status, "rejected");
    }

    /// A `data-name` stays applied when a later directive takes its address, and
    /// its detail says so, as an in-process run's does. A later one the console
    /// refused, and one that gives the same name, replace nothing.
    #[test]
    fn a_data_name_a_later_directive_replaces_says_so() {
        let first = "data-name 0x601040 one";
        let report = |later: &str, echo: &str| {
            let directives: Vec<_> =
                [first, later].iter().map(|spec| crate::assertdecl::parse_one(spec).expect("parses")).collect();
            let transcript = format!("[decomp]> map data-name 0x601040 one\n[decomp]> {echo}\n");
            let report = super::assertion_outcomes(&transcript, &directives, Some("main"));
            assert_eq!(report[0].status, "applied", "{later}");
            assert_eq!(report[1].detail.is_none(), report[1].status == "applied", "{later}");
            report[0].detail.clone()
        };
        let declared = "a later declaration at or over 0x601040 replaces this name";
        for (later, echo, detail) in [
            ("data-name 0x601040 two", "map data-name 0x601040 two", Some("a later statement names the data at 0x601040 `two`")),
            ("data 0x601040 int two", "map address 0x601040 int two", Some(declared)),
            ("function 0x601000-0x601080", "function bounds 0x601000 0x601080", Some(declared)),
            ("data 0x601040 int one", "map address 0x601040 int one", None),
            ("data-name 0x601048 two", "map data-name 0x601048 two", None),
            ("data-name 0x601040 int", "map data-name 0x601040 int\nExecution error: `int` is not a C identifier", None),
        ] {
            assert_eq!(report(later, echo).as_deref(), detail, "{later}");
        }
    }

    /// A script that never reached a directive did not apply it, and saying so is
    /// the difference between a report and a guess.
    #[test]
    fn an_unreached_directive_is_rejected_not_assumed_applied() {
        let directives = vec![crate::assertdecl::parse_one("name v2 buf").expect("parses")];
        let report =
            super::assertion_outcomes("[decomp]> load file /tmp/a.out\n", &directives, Some("main"));
        assert_eq!(report[0].status, "rejected");
        assert!(report[0].detail.as_deref().unwrap_or_default().contains("did not reach"));
    }

    /// No declarations ⇒ the script is byte-identical to what it always was.
    #[test]
    fn build_script_without_declarations_emits_no_boundary_lines() {
        let script = build_script(
            &script_args("/tmp/a.out", "main"),
            Path::new("/tmp/kuna.c"),
            LISTING,
            None,
        );
        assert!(!script.contains("function bounds"), "got:\n{script}");
    }

    /// The whole script: a spaced binary path and a spaced output path must both
    /// reach the console as ONE argument each.  Unquoted, `load file` reads the
    /// tail as the filename and `openfile write` truncates a file at the split.
    #[test]
    fn build_script_quotes_spaced_paths() {
        let script = build_script(
            &script_args("/home/u/test dir/a.out", "main"),
            Path::new("/tmp/out dir/kuna.c"),
            LISTING,
            Some(Path::new("/tmp/out dir/kuna.txt")),
        );
        assert!(
            script.contains("load file \"/home/u/test dir/a.out\"\n"),
            "the image path must be one quoted argument, got:\n{script}"
        );
        assert!(
            script.contains("openfile write \"/tmp/out dir/kuna.c\"\n"),
            "the C output path must be one quoted argument, got:\n{script}"
        );
        assert!(
            script.contains("openfile write \"/tmp/out dir/kuna.txt\"\n"),
            "the regions path must be one quoted argument, got:\n{script}"
        );
    }

    /// An explicit `--target` still yields `load file <target> <path>` with the
    /// path quoted — the 3-token shape that silently dropped the path tail.
    #[test]
    fn build_script_quotes_the_path_after_a_bfd_target() {
        let script = build_script(
            &super::DecompileArgs {
                bfd_target: Some("x86:LE:64:default".into()),
                ..script_args("/home/u/test dir/a.out", "main")
            },
            Path::new("/tmp/kuna.c"),
            LISTING,
            None,
        );
        assert!(
            script.contains("load file x86:LE:64:default \"/home/u/test dir/a.out\"\n"),
            "got:\n{script}"
        );
    }

    #[test]
    fn build_script_for_raw_input_preserves_load_and_output_order() {
        let script = build_script(
            &super::DecompileArgs {
                by_address: true,
                raw: true,
                raw_image: true,
                base: Some(0x4000),
                bfd_target: Some("x86:LE:64:default".into()),
                ..script_args("/tmp/raw image.bin", "0x4000")
            },
            Path::new("/tmp/out dir/kuna.c"),
            LISTING,
            Some(Path::new("/tmp/out dir/regions.txt")),
        );
        assert_eq!(script, concat!(
                "load raw x86:LE:64:default 0x4000 0x4000 \"/tmp/raw image.bin\"\n",
                "option errortoomanyinstructions off\noption listing on\nread symbols\n",
                "function containing 0x4000\nfunction symbol 0x4000\nload addr 0x4000\ndecompile\n",
                "openfile write \"/tmp/out dir/kuna.c\"\nprint C\nprint raw\nclosefile\n",
                "openfile write \"/tmp/out dir/regions.txt\"\nregion blocks\nregion tree\nclosefile\nquit\n",
            ));
    }

    /// The x86 real-mode language id contains a space; the load line quotes it
    /// so the console does not read `Mode:default` as the next argument.
    #[test]
    fn build_script_quotes_a_target_containing_a_space() {
        for raw_image in [true, false] {
            let script = build_script(
                &super::DecompileArgs {
                    by_address: true,
                    raw_image,
                    base: raw_image.then_some(0),
                    bfd_target: Some("x86:LE:16:Real Mode:default".into()),
                    ..script_args("/tmp/dazzle.exe", "0x70")
                },
                Path::new("/tmp/kuna.c"),
                LISTING,
                None,
            );
            let load = script.lines().next().unwrap();
            let expected = if raw_image {
                "load raw \"x86:LE:16:Real Mode:default\" 0x0 0x70 /tmp/dazzle.exe"
            } else {
                "load file \"x86:LE:16:Real Mode:default\" /tmp/dazzle.exe"
            };
            assert_eq!(load, expected);
        }
    }

    /// A checked-in fixture path, so the architecture classification behind the
    /// discovery bundle reads a real object rather than a guess.
    fn fixture(name: &str) -> String {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .join("decompiler/crates/kuna-analysis/tests/fixtures")
            .join(name)
            .canonicalize()
            .expect("fixture")
            .to_str()
            .expect("utf-8 fixture path")
            .to_string()
    }

    /// The two attempts are one table split in two: what a non-x86-64 image
    /// holds back is exactly what the in-process drivers inject up front, so the
    /// widened retry reaches the inventory `kuna functions` reports and not some
    /// third configuration.
    #[test]
    fn the_retry_widens_to_the_in_process_drivers_bundle() {
        let arm = fixture("entrymain_arm");
        let full = decompile_all::driver_default_options(&arm, true, true, &[]);
        assert_eq!(full, WIDENED, "the non-x86-64 bundle");
        let (base, discovery): (Vec<_>, Vec<_>) = full
            .into_iter()
            .partition(|(name, _)| matches!(*name, "listing" | "errortoomanyinstructions"));
        assert_eq!(base, LISTING, "the first attempt");
        assert_eq!(discovery, &WIDENED[2..], "held back for the retry");
    }

    /// x86-64 has nothing to hold back, so there is no second attempt to make:
    /// the Listing is measured entry-neutral there and the gap-walk can
    /// over-produce, which is why the bundle is non-x86-64 only.
    #[test]
    fn there_is_no_retry_to_make_on_x86_64() {
        let full = decompile_all::driver_default_options(&fixture("fauxware"), true, true, &[]);
        assert_eq!(full, LISTING);
    }

    /// Naming an option skips its injection on this surface exactly as it does
    /// on the in-process ones, so `--option aif off` is not silently re-enabled
    /// by the retry.
    #[test]
    fn the_bundle_yields_to_a_named_option() {
        let options = vec![("aif".to_string(), "off".to_string())];
        let full = decompile_all::driver_default_options(&fixture("entrymain_arm"), true, true, &options);
        assert_eq!(
            full,
            &[("errortoomanyinstructions", "off"), ("listing", "on"), ("funcstart_patterns", "on")]
        );
    }

    /// The widened attempt emits its extra options where the console can still
    /// act on them: ahead of `read symbols`, which is where the analysis passes
    /// are committed.
    #[test]
    fn the_widened_script_puts_the_bundle_before_the_commit() {
        let script = build_script(
            &script_args(&fixture("entrymain_arm"), "sub_410"),
            Path::new("/tmp/kuna.c"),
            WIDENED,
            None,
        );
        let (before, after) = script.split_once("read symbols").expect("read symbols");
        for line in [
            "option listing on",
            "option funcstart_patterns on",
            "option aif on",
        ] {
            assert!(
                before.contains(&format!("{line}\n")),
                "missing {line}:\n{script}"
            );
        }
        assert!(after.contains("load function sub_410"), "got:\n{script}");
    }

    /// The retry fires on a MISS and on nothing else: an ambiguous selector, a
    /// load failure or a pipeline abort all mean the name was understood, and
    /// widening the inventory would only change the answer for the worse.
    #[test]
    fn only_a_name_miss_is_retryable() {
        assert!(is_unknown_function("Execution error: no function matches \"sub_410\""));
        assert!(is_unknown_function("Unknown function name: nope"));
        assert!(is_unknown_function("Bad namespace: a::b"));
        assert!(!is_unknown_function("Execution error: selector \"main\" is ambiguous"));
        assert!(!is_unknown_function(EMPTY_SCOPE));
        assert!(!is_unknown_function(COMMIT_FAILED));
    }

    /// A script over ordinary paths is unchanged, quotes and all absent.
    #[test]
    fn build_script_is_unchanged_for_ordinary_paths() {
        let script = build_script(
            &script_args("/home/u/a.out", "main"),
            Path::new("/tmp/kuna.c"),
            LISTING,
            None,
        );
        assert!(
            script.contains("load file /home/u/a.out\n"),
            "got:\n{script}"
        );
        assert!(
            script.contains("openfile write /tmp/kuna.c\n"),
            "got:\n{script}"
        );
        assert!(
            !script.contains('"'),
            "no quoting where none is needed:\n{script}"
        );
    }

    /// Quoting cannot rescue a newline — the transport is one command per line —
    /// so it is diagnosed instead of silently producing a broken script.
    #[test]
    fn a_newline_in_the_path_is_diagnosed_not_quoted() {
        assert!(reject_unquotable("binary path", "/home/u/a.out").is_ok());
        assert!(reject_unquotable("binary path", "/home/u/test dir/a.out").is_ok());

        let err =
            reject_unquotable("binary path", "/home/u/nl\ndir/a.out").expect_err("must be rejected");
        assert!(err.contains("binary path contains a newline"), "got: {err}");
        assert!(err.contains("one command per line"), "got: {err}");
        assert!(reject_unquotable("temp directory", "/tmp/cr\rdir/x.c").is_err());
    }

    /// The contract that matters is the round trip: whatever `console_path`
    /// emits, the console's own `read_filename` must read back as the original
    /// path — one argument, byte for byte.
    ///
    /// The producer (`kuna-cli`) and the consumer (`kuna-console`) are different
    /// crates, so nothing but this test holds their escaping rules together; an
    /// edit to either side that breaks the pairing fails here rather than in a
    /// user's spaced directory.
    #[test]
    fn console_path_round_trips_through_the_console_reader() {
        use kuna_console::interface::CommandStream;

        for original in [
            "/home/u/a.out",
            "/home/u/test dir/a.out",
            "/home/u/two  spaces/a.out",
            " /leading/space",
            "/trailing/space ",
            r"C:\Users\John Doe\a.out",
            r"C:\Users\u\a.out",
            "/odd \"name\"/a.out",
            r"/back\slash and space/a.out",
            "/tab\there/a.out",
        ] {
            let emitted = console_path(original);
            let mut s = CommandStream::new(&emitted);
            assert_eq!(
                s.read_filename(),
                original,
                "round trip failed for {original:?} (emitted {emitted:?})"
            );
        }
    }

    /// An IMAGE-scoped directive is emitted before `read symbols`, and a
    /// `readonly` one turns read-only propagation on ahead of the caller's own
    /// `--option`s so an explicit `--option readonly off` still wins.
    ///
    /// The order is load-bearing, not cosmetic: mapping a symbol folds the range
    /// property into its `SymbolEntry` and never consults the range again, so a
    /// `readonly` emitted after `read symbols` is silently inert over every
    /// address the loader named.
    #[test]
    fn a_range_directive_precedes_read_symbols_and_turns_readonly_on() {
        let script = build_script(
            &super::DecompileArgs {
                options: vec![("readonly".into(), "off".into())],
                assertions: vec![
                    crate::assertdecl::parse_one("readonly 0x404028+8").unwrap(),
                    crate::assertdecl::parse_one("volatile 0x50000000+4").unwrap(),
                ],
                ..script_args("/tmp/a.out", "sample")
            },
            Path::new("/tmp/kuna.c"),
            LISTING,
            None,
        );
        let at = |needle: &str| {
            script
                .lines()
                .position(|l| l == needle)
                .unwrap_or_else(|| panic!("{needle:?} missing from:\n{script}"))
        };
        assert!(
            at("option readonly on") < at("option readonly off"),
            "{script}"
        );
        assert!(at("readonly 0x404028 8") < at("read symbols"), "{script}");
        assert!(at("volatile 0x50000000 4") < at("read symbols"), "{script}");
        // No symbol-scoped directive ⇒ still exactly one `decompile`.
        assert_eq!(
            script.lines().filter(|l| *l == "decompile").count(),
            1,
            "{script}"
        );
    }

    /// With no range directive the script is untouched — no `option readonly`
    /// line appears from nowhere.
    #[test]
    fn no_range_directive_leaves_the_readonly_option_alone() {
        let script = build_script(
            &super::DecompileArgs {
                assertions: vec![crate::assertdecl::parse_one("name v2 buf").unwrap()],
                ..script_args("/tmp/a.out", "sample")
            },
            Path::new("/tmp/kuna.c"),
            LISTING,
            None,
        );
        assert!(!script.contains("option readonly"), "{script}");
    }

    /// The same round trip inside a whole `load file` line, which is how the
    /// console actually sees it: the command words are consumed first and the
    /// path must survive as the single remaining argument.
    #[test]
    fn a_spaced_path_is_one_argument_in_the_load_file_line() {
        use kuna_console::interface::CommandStream;

        let original = "/home/u/test dir/a.out";
        let script = build_script(
            &script_args(original, "main"),
            Path::new("/tmp/kuna.c"),
            LISTING,
            None,
        );
        let line = script
            .lines()
            .next()
            .expect("the script opens with load file");

        let mut s = CommandStream::new(line);
        assert_eq!(s.read_token(), "load");
        assert_eq!(s.read_token(), "file");
        let filename = s.read_filename();
        s.skip_ws();
        assert!(
            s.eof(),
            "the path must exhaust the line, not leave a second argument"
        );
        assert_eq!(filename, original);
    }
}
