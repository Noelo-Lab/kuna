//! `kuna decompile-project` — whole-binary **project export**.
//!
//! ```text
//!   kuna decompile-project <binary> [-o|--output DIR] [--layout single|per-function]
//!                          [--functions a,b,..|@FILE]..
//!                          [--addr 0xVMA|@FILE].. [--max-fn-seconds N]
//!                          [--stream | --progress]
//!                          [--mode auto|reliable|aggressive|fast] [--option N V]..
//!                          [--jobs N|auto] [--jobs-chunk N] [--jobs-full-load]
//!                          [--isa auto|arm|thumb] [--slice ARCH] [--target T]
//!                          [--sleighpath D]
//! ```
//!
//! Loads + analyzes the binary once (the `decompile-all` in-process path, with
//! omitted `--mode` resolved from file size) and writes a **project folder** — default
//! `<binary-filename>.kuna/` next to the binary, `-o DIR` overrides — designed
//! so a human or LLM can study the binary and attempt recompilation:
//!
//! * `<name>.c`   — every selected executable function (`// Function: <name> @ <addr>`
//!   headers, exactly the `decompile-all` rendering), `#include "<name>.h"`.
//!   Definitions of the data in memories apart from the code follow, with the
//!   initial values the image holds.
//! * `<name>.h`   — include-guarded recompile prelude (core scalar +
//!   `undefined` typedefs), the user-defined type definitions
//!   (`print_c_types`), an `extern` declaration for every global the `.c`
//!   names by address (`globalref`), and one prototype per decompiled function
//!   (`print_c_prototype` — token-identical to the `.c` definition line).
//! * `<name>.asm` — full labeled linear disassembly of every CODE section:
//!   `<name>:` labels matching the `.c` function names, per-function
//!   `; arg:` / `; stack:` comments mapping decompiled variables to stack
//!   offsets, undecodable bytes as `db` lines, and a `; --- data ---` tail
//!   listing the named globals plus every `dat_[<SPACE>_]<hex>` address the `.c`
//!   references, with raw bytes. A `--functions`/`--addr` export sweeps only
//!   the selected functions' code (`kuna_console::kuna_asmscope`).
//! * `README.md`  — binary metadata (size, arch, entry point, sections,
//!   function counts) and the artifact/labeling conventions.
//!
//! `--layout per-function` (issue #1971) replaces `<name>.c` with one file per
//! function, `funcs/0x<window>/0x<addr>.c`, and an `index.jsonl` whose rows name
//! each file in `path`, so a consumer of a large export reads one function
//! without slicing a whole-program `.c`. A `<name>.c` is then written only for
//! those data definitions.
//!
//! `--stream` writes the same folder INCREMENTALLY — the artifacts appear
//! before the run finishes, entry-point-first, with an `index.jsonl` per-function
//! feed and a `.streaming` status file — at the cost of a decompile-ordered
//! `.c` and an `.asm` whose variable comments move to their own section
//! ([`crate::project_stream`]).  `--progress` keeps the feed and the status file
//! but runs this module's export unchanged, so the artifacts are the non-stream
//! ones and as reproducible under `--jobs N`.
//!
//! Individual failures remain records and exit 0 while at least one body was
//! produced. A non-empty selection that produced zero bodies exits nonzero only
//! after every artifact is complete (and a streamed export has removed its
//! `.streaming` marker), with the summary on stdout and a run-level diagnostic
//! on stderr. A rejected `--assert` under `--assert-strict`, or one the pipeline
//! refused, exits nonzero the same way. Load errors, an empty target set, and I/O
//! errors also exit nonzero.
//!
//! The decompile loop and the four artifact builders live in the shared
//! decompile-project core (`kuna_console::project` — also reused by the
//! `kuna_wasm` front-end); this module keeps the CLI wrapper + orchestration.

use std::path::{Path, PathBuf};

use kuna_console::engine::ConsoleProgram;
use kuna_console::project::{
    build_asm, build_c, build_data, build_header, build_selection_asm, collect_dat_addrs,
    decompile_export_targets_watched, function_file_path, render_function_file, render_readme,
    BatchOutcome, FuncResult, ReadmeCounts, ReadmeFacts, ReadmeLayout, FUNCTION_FILES_DIR,
};
use kuna_decomp::decompile_drive::{print_c_recompile_prelude, print_c_types};

use crate::decompile_all::{
    decompile_targets_pooled, load_program, parse_args, resolve_targets, synth_base, Args,
    DriverDefaults,
};
use crate::jobs::PoolWatch;
use crate::project_stream::StreamMode;

/// `kuna decompile-project` entry point.
pub fn run(argv: &[String]) -> i32 {
    // Wrapper parse: extract `-o/--output`, intercept help, reject the
    // decompile-all-only flags, and hand the remainder to the shared parser.
    let mut output: Option<String> = None;
    let mut stream = false;
    let mut progress = false;
    let mut layout = CLayout::Single;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--stream" => stream = true,
            "--progress" => progress = true,
            "--layout" => {
                let parsed = argv.get(i + 1).ok_or_else(|| "--layout requires a value".to_string())
                    .and_then(|value| CLayout::parse(value));
                match parsed {
                    Ok(parsed) => layout = parsed,
                    Err(e) => {
                        eprintln!("error: {e}");
                        usage();
                        return 2;
                    }
                }
                i += 1;
            }
            "-o" | "--output" => {
                if i + 1 >= argv.len() {
                    eprintln!("error: {} requires a value", argv[i]);
                    usage();
                    return 2;
                }
                output = Some(argv[i + 1].clone());
                i += 1;
            }
            "-h" | "--help" => {
                usage();
                return 0;
            }
            "--json" | "--no-vars" => {
                eprintln!("error: {} is not a decompile-project option", argv[i]);
                usage();
                return 2;
            }
            other => rest.push(other.to_string()),
        }
        i += 1;
    }
    let args = match parse_args(&rest, "decompile-project") {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            usage();
            return 2;
        }
    };
    // `--stream` already reports progress, so it wins when both are given.
    let mode = if stream {
        Some(StreamMode::Stream)
    } else if progress {
        Some(StreamMode::Progress)
    } else {
        None
    };
    // An unqualified `--assert` directive binds to "the function under
    // decompile", which a whole-binary streamed run would apply to every one of
    // them in turn.
    if stream && !args.assertions.is_empty() {
        eprintln!(
            "error: --assert and --stream are exclusive: a streamed export decompiles every \
             function in turn, so an unqualified directive would bind to all of them. Re-run \
             without --stream."
        );
        return 2;
    }
    let run = match mode {
        Some(mode) => {
            if mode == StreamMode::Stream {
                crate::decompile_all::warn_protoorder_inert(&args.options, "decompile-project --stream");
            }
            crate::project_stream::run(&args, output.as_deref(), mode, layout)
        }
        None => decompile_project(&args, output.as_deref(), layout, None),
    };
    match run {
        Ok(completion) => emit_completion(completion),
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// `--layout`: how a project export lays out its C.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CLayout {
    /// `single`, the default: every function in `<name>.c`.
    #[default]
    Single,
    /// `per-function` (issue #1971): one file per function under `funcs/`,
    /// named by its address, and an `index.jsonl` row pointing at each.
    PerFunction,
}

impl CLayout {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "single" => Ok(Self::Single),
            "per-function" => Ok(Self::PerFunction),
            _ => Err(format!("invalid --layout value {value:?} (single or per-function)")),
        }
    }
}

/// Each result's file under `funcs/`, in order. A second result at one address
/// (two names selected for one entry) gets `_2`, and so on.
pub(crate) fn function_paths(results: &[FuncResult]) -> Vec<String> {
    let mut taken = std::collections::BTreeSet::new();
    results.iter().map(|r| unique_function_path(r.address, &mut taken)).collect()
}

pub(crate) fn unique_function_path(address: u64, taken: &mut std::collections::BTreeSet<String>) -> String {
    let path = function_file_path(address);
    if taken.insert(path.clone()) {
        return path;
    }
    let stem = path.strip_suffix(".c").unwrap_or(&path).to_string();
    (2u64..)
        .map(|n| format!("{stem}_{n}.c"))
        .find(|candidate| taken.insert(candidate.clone()))
        .expect("an unused suffix")
}

/// Remove what a previous export left that this per-function export replaces:
/// the function files under `funcs/` and a single-layout `<name>.c`, so the
/// folder never pairs this run's index with another run's bodies. Only the
/// names this layout writes (`0x<window>/0x<addr>[_<n>].c`, `addr` in `window`)
/// are removed, and then any folder that is left empty: `-o` may name a folder
/// that holds other files. A link is never followed: a `funcs/`, window folder
/// or function file that is a symlink is unlinked, and what it names stays.
pub(crate) fn clear_function_files(out_dir: &Path, file_name: &str) -> Result<(), String> {
    let funcs = out_dir.join(FUNCTION_FILES_DIR);
    match std::fs::symlink_metadata(&funcs) {
        Ok(meta) if meta.file_type().is_symlink() => unlink(&funcs)?,
        Ok(meta) if meta.is_dir() => {
            let windows = std::fs::read_dir(&funcs).map_err(|e| format!("cannot read {}: {e}", funcs.display()))?;
            for window in windows.flatten() {
                let Some(base) = window.file_name().to_str().and_then(window_address) else { continue };
                // `DirEntry::file_type` does not follow a link.
                let Ok(kind) = window.file_type() else { continue };
                if kind.is_symlink() {
                    unlink(&window.path())?;
                    continue;
                }
                if !kind.is_dir() {
                    continue;
                }
                let Ok(files) = std::fs::read_dir(window.path()) else { continue };
                for file in files.flatten() {
                    let ours = file.file_name().to_str().is_some_and(|name| is_function_file_name(base, name));
                    if ours && file.file_type().is_ok_and(|t| t.is_file() || t.is_symlink()) {
                        unlink(&file.path())?;
                    }
                }
                let _ = std::fs::remove_dir(window.path());
            }
            let _ = std::fs::remove_dir(&funcs);
        }
        _ => {}
    }
    let single = out_dir.join(format!("{file_name}.c"));
    match std::fs::remove_file(&single) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot remove {}: {e}", single.display())),
    }
}

/// Remove `path` itself: a file, or a link to anything (Windows removes a link
/// to a folder with `remove_dir`).
fn unlink(path: &Path) -> Result<(), String> {
    std::fs::remove_file(path)
        .or_else(|_| std::fs::remove_dir(path))
        .map_err(|e| format!("cannot remove {}: {e}", path.display()))
}

/// The value of a `0x<hex>` name as `format!("0x{:x}")` spells it: lowercase,
/// no leading zero.
fn canonical_hex(name: &str) -> Option<u64> {
    let hex = name.strip_prefix("0x")?;
    let value = u64::from_str_radix(hex, 16).ok()?;
    (format!("{value:x}") == hex).then_some(value)
}

/// The address of a window folder's name: a 64 KiB-aligned `0x<hex>`.
fn window_address(name: &str) -> Option<u64> {
    canonical_hex(name).filter(|window| window & 0xffff == 0)
}

/// Whether `name` is a file [`function_file_path`] or [`unique_function_path`]
/// puts in the window folder at `window`: `0x<addr>.c` or `0x<addr>_<n>.c`,
/// `n` from 2, with `addr` in that window.
fn is_function_file_name(window: u64, name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".c") else { return false };
    let addr = match stem.split_once('_') {
        Some((addr, n)) if n.parse::<u64>().is_ok_and(|v| v >= 2 && v.to_string() == n) => addr,
        Some(_) => return false,
        None => stem,
    };
    canonical_hex(addr).is_some_and(|addr| addr & !0xffff == window)
}

/// Make `dir` a real folder: a link there is unlinked first, so a write below it
/// never lands outside the export.
fn real_dir(dir: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() => return Ok(()),
        Ok(meta) if meta.file_type().is_symlink() => unlink(dir)?,
        _ => {}
    }
    match std::fs::create_dir(dir) {
        Err(e) if !std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir()) => {
            Err(format!("cannot create {}: {e}", dir.display()))
        }
        _ => Ok(()),
    }
}

/// Writes per-function files, creating each 64 KiB window's folder once.
#[derive(Default)]
pub(crate) struct FunctionFiles {
    dirs: std::collections::BTreeSet<PathBuf>,
    /// Files and bytes written.
    pub(crate) files: usize,
    pub(crate) bytes: u64,
}

impl FunctionFiles {
    /// Write `text` to `path` under `out_dir`. Every folder below `out_dir` on
    /// the way, and the file itself, is made a real one rather than followed if
    /// it is a link.
    pub(crate) fn write(&mut self, out_dir: &Path, path: &str, text: &str) -> Result<(), String> {
        let full = out_dir.join(path);
        if let Some(dir) = full.parent() {
            if !self.dirs.contains(dir) {
                let mut at = out_dir.to_path_buf();
                for part in Path::new(path).parent().into_iter().flat_map(Path::components) {
                    at.push(part);
                    real_dir(&at)?;
                }
                self.dirs.insert(dir.to_path_buf());
            }
        }
        if std::fs::symlink_metadata(&full).is_ok_and(|meta| meta.file_type().is_symlink()) {
            unlink(&full)?;
        }
        std::fs::write(&full, text).map_err(|e| format!("cannot write {}: {e}", full.display()))?;
        self.files += 1;
        self.bytes += text.len() as u64;
        Ok(())
    }

    /// The completion summary's entry for the folder.
    pub(crate) fn summary(&self) -> (String, String) {
        (format!("{FUNCTION_FILES_DIR}/"), format!("{} files, {} bytes", self.files, self.bytes))
    }
}

pub(crate) struct ProjectCompletion {
    pub(crate) summary: String,
    pub(crate) error: Option<String>,
}

pub(crate) fn emit_completion(completion: ProjectCompletion) -> i32 {
    let status = crate::output::emit_with_status(
        &completion.summary,
        i32::from(completion.error.is_some()),
    );
    if let Some(error) = completion.error {
        eprintln!("error: {error}");
    }
    status
}

fn usage() {
    eprintln!(
        "usage: kuna decompile-project <binary> [-o|--output DIR] [--layout single|per-function] \\\n\
         \x20                   [--functions a,b,..|@FILE].. \\\n\
         \x20                   [--addr 0xVMA|@FILE].. [--rva OFFSET|@FILE].. \\\n\
         \x20                   [--max-fn-seconds N] [--max-fn-memory MiB] \\\n\
         \x20                   [--mode auto|reliable|aggressive|fast] \\\n\
         \x20                   [--jobs N|auto] [--jobs-chunk N] [--jobs-full-load] \\\n\
         \x20                   [--stream | --progress] \\\n\
         \x20                   [--define-function S[-E][=N]|@FILE].. \\\n\
         \x20                   [--boundaries S-E[=N]|@FILE].. [--strict-boundaries] \\\n\
         \x20                   [--svd FILE] \\\n\
         \x20                   [--option N V].. [--isa auto|arm|thumb] [--slice ARCH] [--target T] [--sleighpath D]\n\
         \x20                   [--raw-image --target T --base VMA (--entry|--addr VMA)..]\n\
         \n\
         Decompile a whole binary in one in-process load and write a project folder\n\
         (default `<binary-filename>.kuna/` next to the binary; -o DIR overrides):\n\
         \x20 <name>.c    every selected executable function (#include \"<name>.h\"),\n\
         \x20             then initial values of data outside the code space\n\
         \x20 <name>.h    recompile prelude + type definitions + globals named by\n\
         \x20             address + prototypes\n\
         \x20 <name>.asm  labeled disassembly (function labels, stack-var comments,\n\
         \x20             dat_<hex> data labels with raw bytes); with --functions or\n\
         \x20             --addr, of the selected functions' code only\n\
         \x20 README.md   binary metadata (size, arch, entry, sections, counts)\n\
         --layout per-function writes funcs/0x<window>/0x<addr>.c, one file per\n\
         function (<window> is the address rounded down to 64 KiB), plus an\n\
         index.jsonl row per function whose `path` names its file, in place of\n\
         <name>.c; --layout single, the default, writes <name>.c.\n\
{}\
         --functions and --addr are repeatable and add up; @FILE reads either list\n\
         from a file, one entry per line with # comments (see decompile-all -h).\n\
         --rva OFFSET|@FILE selects like --addr at the image base plus OFFSET.\n\
         Unfiltered fast exports default to 10 seconds per function; other runs\n\
         default to 120. --max-fn-seconds overrides that policy (0 disables).\n\
         --max-fn-memory MiB stops a function once the process decompiling it\n\
         holds more than MiB resident and the function added 64 MiB or more\n\
         (omitted: under a cgroup memory cap, once it grew by the cap's margin\n\
         and the cgroup nears its cap; 0 disables).\n\
         --jobs N spreads the per-function decompile over N worker processes\n\
         (auto = this machine's parallelism, capped at 16; 1, the default, is\n\
         serial). Without --stream the artifacts are identical to a --jobs 1 run\n\
         with --option protoorder off on both, synthesized struct_N names and the\n\
         .h included: a worker cannot see another worker's callees, so the pool\n\
         does not type call arguments callee-first the way a serial export does,\n\
         nor declare a global or table an array (option elemptr)\n\
         (with --stream, workers run with structsynth off).\n\
         Progress goes to\n\
         stderr, and peak memory is roughly N times one worker's RSS.\n\
         --stream writes the folder as the run goes instead of at the end: the entry\n\
         point and what it calls are written first, index.jsonl announces each\n\
         finished function and .streaming reports progress until the export\n\
         completes. The .c is then in decompile order. Not available with --assert.\n\
         --progress keeps the live .streaming and index.jsonl feed but writes\n\
         .c/.h/.asm/README at the end, byte-identical to the export without it (so\n\
         reproducible under --jobs N), and index.jsonl in address order.\n\
         Individual function failures are recorded in the artifacts. A mixed run\n\
         exits 0; a selected set that produced no body exits 1 only after all\n\
         artifacts are complete. A rejected --assert exits 1 the same way under\n\
         --assert-strict, and a directive the pipeline refused always does.\n\
         Load errors / an empty target set / I/O errors also exit nonzero.",
        crate::decompile_all::BOUNDARIES_HELP
    );
}

/// What a `--progress` export observes of [`decompile_project`]:
/// the same export, reported on while it runs.
pub(crate) trait ExportWatch: PoolWatch {
    /// Load the program; the watcher keeps its own clock running meanwhile.
    fn load(&self, args: &Args) -> Result<ConsoleProgram, String>;
    /// The target set is final and the decompile starts.
    fn decompiling(&self, prog: &ConsoleProgram, total: usize) -> Result<(), String>;
    /// The artifacts are about to be built and written.
    fn finalizing(&self);
    /// The four artifacts are written; `results` are in the `.c`'s order, and
    /// `paths` are their files in a per-function export.  Returns any further
    /// files it wrote, for the completion summary.
    fn written(
        &self,
        out_dir: &Path,
        file_name: &str,
        results: &[FuncResult],
        paths: Option<&[String]>,
    ) -> Result<Vec<(String, String)>, String>;
}

/// The whole flow: load once → decompile every target (with prototypes) →
/// build the four artifacts → write them all at the end.
pub(crate) fn decompile_project(
    args: &Args,
    output: Option<&str>,
    layout: CLayout,
    watch: Option<&dyn ExportWatch>,
) -> Result<ProjectCompletion, String> {
    let binary_path = std::fs::canonicalize(&args.binary)
        .map_err(|_| format!("binary not found: {}", args.binary))?;
    let file_name = binary_path
        .file_name()
        .ok_or_else(|| format!("binary has no file name: {}", binary_path.display()))?
        .to_string_lossy()
        .into_owned();
    let out_dir: PathBuf = match output {
        Some(dir) => PathBuf::from(dir),
        None => binary_path
            .parent()
            .ok_or_else(|| format!("binary has no parent directory: {}", binary_path.display()))?
            .join(format!("{file_name}.kuna")),
    };

    let load_started = std::time::Instant::now();
    let mut prog = match watch {
        Some(watch) => watch.load(args)?,
        None => load_program(args, DriverDefaults::Decompile)?,
    };
    // The `.c` declares its globals in C, so a namespaced data name keeps
    // its symbol-table spelling.
    prog.use_linkage_data_names();
    let load_seconds = load_started.elapsed().as_secs_f64();
    // Per-function watchdog — same driver policy as `decompile-all` (10 s for
    // an unfiltered fast export, 120 s otherwise, 0 disables): a non-converging
    // function becomes its own error record instead of hanging the export.
    crate::decompile_all::arm_fn_budgets(&mut prog, args);
    // (kuna outlang) The project export is C-shaped end to end: a `.c`/`.h`
    // split, a `#include`-bearing recompile prelude, and one C prototype per
    // function. Emitting a non-C body into that skeleton would produce artifacts
    // that are neither valid C nor a usable module, so this surface refuses
    // rather than half-honouring the request. `decompile` and `decompile-all`
    // carry the other languages.
    if prog.arch().print().get_name() != "c-language" {
        return Err(format!(
            "project export is C-only in this release (got {}); use `kuna decompile` or \
             `kuna decompile-all --json` for other output languages",
            prog.arch().print().get_name()
        ));
    }
    let targets = resolve_targets(&prog, args)?;
    if targets.is_empty() {
        return Err(format!("no functions selected/discovered in {}", args.binary));
    }
    crate::interior::selections(&prog, args, &targets);
    if let Some(watch) = watch {
        watch.decompiling(&prog, targets.len())?;
    }
    let mut landed = |r: &FuncResult| {
        if let Some(watch) = watch {
            watch.landed(std::slice::from_ref(r));
        }
    };

    // `--jobs N`: the per-function loop fans out over worker processes, but the
    // parent's program stays loaded — the `.asm` section sweep and the README
    // metadata are whole-program artifacts only it can build. The `.h` type
    // block is the exception: `print_c_types` renders types the DECOMPILE
    // interns, so in a sharded run it has to come back from the workers.
    // (kuna `protoorder`) The export keeps a `structsynth` ledger, and which
    // `struct_N` a layout becomes is decided by the order the program is
    // visited in. So it takes `decompile-all`'s callee-first order under the
    // same conditions: a name means the same record on both surfaces.
    let whole = args.addrs.is_empty() && args.names.is_none();
    let (callee_first, explicit) =
        crate::decompile_all::callee_first_decision(&prog, args, targets.len(), whole);
    let (mut results, pooled_types) = if args.jobs > 1 {
        if callee_first {
            eprintln!(
                "note: --jobs decompiles without the callee-first order (option protoorder, on by \
                 default), so call-argument types, which globals and tables are arrays, and \
                 what a PLT stub passes on can differ from a serial run; add --option \
                 protoorder off to make the two byte-identical"
            );
        }
        let inventory = prog.function_entries_canonical();
        let pooled = decompile_targets_pooled(
            args,
            &targets,
            &inventory,
            /* want_proto= */ true,
            /* want_provenance= */ false,
            /* want_types= */ true,
            load_seconds,
            synth_base(&prog),
            callee_first,
            crate::decompile_all::worker_discovery(&prog),
            watch.map(|w| w as &dyn PoolWatch),
        )?;
        (pooled.results, pooled.types)
    } else if callee_first {
        if explicit && !whole {
            eprintln!(
                "note: --option protoorder: {} of this binary's entries selected; a callee \
                 outside the selection is not decompiled, so it states nothing",
                targets.len()
            );
        }
        let base = kuna_console::project::export_options(targets.len() == 1);
        let funcs = crate::decompile_all::decompile_callee_first(
            &mut prog, args, targets, explicit, whole, base, &mut landed,
        );
        (funcs, None)
    } else {
        // (kuna `gottailcall`) A selection decompiles the export a PLT stub
        // tail-calls by itself when the selection leaves it out, as `decompile`
        // and a narrowed `decompile-all` do (`decompile_all::decompile_entries`),
        // so the stub takes the export's prototype here too.
        prog.arch_mut().kuna_tail_callee_batch = !whole;
        let funcs = crate::decompile_all::decide_selected(&mut prog, args, targets, &mut |prog, targets, first| {
            if first {
                decompile_export_targets_watched(prog, targets, &mut landed)
            } else {
                kuna_console::project::decompile_export_targets(prog, targets)
            }
        });
        prog.arch_mut().kuna_tail_callee_batch = false;
        (funcs, None)
    };
    if let Some(watch) = watch {
        watch.finalizing();
    }
    // Every artifact is address-ordered (resolve_targets only guarantees that
    // for the no-filter default; --addr/--functions arrive in user order).
    results.sort_by(|a, b| a.address.cmp(&b.address).then_with(|| a.name.cmp(&b.name)));

    // `print_c_types` AFTER the decompile loop: user-defined types are interned
    // into the factory as functions decompile.
    let prelude = kuna_console::kuna_entryregister::program_comment(&prog) + &print_c_recompile_prelude(prog.arch());
    let types = pooled_types.unwrap_or_else(|| print_c_types(prog.arch_mut()));

    let header = build_header(&file_name, &prelude, &types, &results)?;
    let per_function = layout == CLayout::PerFunction;
    let data = build_data(&prog, &prelude, &types, &results, None, !whole);
    // The per-function layout has a `<name>.c` only for the data.
    let single_c = !per_function || !data.is_empty();
    let c_file = build_c(&file_name, if per_function { &[] } else { &results }) + &data;
    let dat_addrs = collect_dat_addrs(&results);
    let asm = if whole {
        build_asm(&prog, &results, &dat_addrs, &file_name)
    } else {
        build_selection_asm(&prog, &results, &dat_addrs, &file_name)
    };
    // The CLI's `| Path |` row prints the canonicalized on-disk path (the wasm
    // front-end passes a virtual label instead), so output stays byte-identical.
    let facts = ReadmeFacts {
        selection: !whole,
        per_function,
        data: !data.is_empty(),
        ..ReadmeFacts::snapshot(&binary_path, &binary_path.display().to_string(), &file_name, &prog)
    };
    let readme = render_readme(&facts, Some(ReadmeCounts::of(&results)), ReadmeLayout::Standard);

    std::fs::create_dir_all(&out_dir)
        .map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    let mut sizes: Vec<(String, String)> = Vec::new();
    let paths = per_function.then(|| function_paths(&results));
    if let Some(paths) = &paths {
        clear_function_files(&out_dir, &file_name)?;
        let mut files = FunctionFiles::default();
        for (r, path) in results.iter().zip(paths) {
            files.write(&out_dir, path, &render_function_file(&file_name, r))?;
        }
        sizes.push(files.summary());
    }
    let single = format!("{file_name}.c");
    for (base, text) in [
        (single.clone(), &c_file),
        (format!("{file_name}.h"), &header),
        (format!("{file_name}.asm"), &asm),
        ("README.md".to_string(), &readme),
    ] {
        if !single_c && base == single {
            continue;
        }
        let path = out_dir.join(&base);
        std::fs::write(&path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        sizes.push((base, format!("{} bytes", text.len())));
    }
    match watch {
        Some(watch) => sizes.extend(watch.written(&out_dir, &file_name, &results, paths.as_deref())?),
        None => {
            if let Some(paths) = &paths {
                let index = crate::project_stream::final_index(&results, &file_name, Some(paths));
                let path = out_dir.join(crate::project_stream::INDEX_FILE);
                std::fs::write(&path, &index).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
                sizes.push((crate::project_stream::INDEX_FILE.to_string(), format!("{} bytes", index.len())));
            }
        }
    }

    let ok = results.iter().filter(|r| r.error.is_none()).count();
    let failed = results.len() - ok;
    let outcomes = prog.assertion_outcomes();
    let rejected = crate::decompile_all::report_rejected_assertions(&outcomes);
    let refused = crate::decompile_all::any_refused_assertion(&outcomes);
    let assertion_error = if refused {
        Some("the pipeline refused an assertion; exported C was produced without it".to_owned())
    } else if args.assert_strict && rejected {
        Some("one or more assertions were rejected (--assert-strict)".to_owned())
    } else {
        None
    };
    let error = BatchOutcome::of(&results).all_failed_error(&args.binary).or(assertion_error);
    let files = sizes
        .iter()
        .map(|(n, s)| format!("{n} ({s})"))
        .collect::<Vec<_>>()
        .join(", ");
    let coverage = whole.then(|| kuna_console::kuna_coverage::Code::of(&prog).measure_results(&results));
    Ok(ProjectCompletion {
        summary: format!(
            "wrote {}: {files}; functions: {ok} ok, {failed} failed{}{}\n",
            out_dir.display(),
            bad_instruction_clause(&results),
            coverage_clause(coverage.as_ref())
        ),
        error,
    })
}

/// The completion line's `; N ran into bad instructions` clause: how many
/// functions decompiled with undecodable bytes in their flow. Empty when none
/// did, so a clean export's line is unchanged.
pub(crate) fn bad_instruction_clause(results: &[FuncResult]) -> String {
    match results.iter().filter(|r| r.hit_bad_instruction()).count() {
        0 => String::new(),
        n => format!("; {n} ran into bad instructions"),
    }
}

/// (kuna `coverage`) The completion line's `; code: ...` clause: how much of the
/// program's executable bytes a whole-binary export lifted and decompiled, NUL
/// bytes no function lifted left out. Empty for a narrowed export, and when the
/// image publishes no executable bytes.
pub(crate) fn coverage_clause(coverage: Option<&kuna_console::kuna_coverage::Coverage>) -> String {
    let Some(coverage) = coverage else {
        return String::new();
    };
    let (Some(lifted), Some(decompiled)) = (coverage.lifted_share(), coverage.decompiled_share()) else {
        return String::new();
    };
    format!(
        "; code: {} lifted, {} decompiled of {} bytes",
        percent(lifted),
        percent(decompiled),
        coverage.share_total()
    )
}

/// `share` as a percentage to one decimal, never rounded up to a whole 100.
fn percent(share: f64) -> String {
    let shown = format!("{:.1}%", share * 100.0);
    if share < 1.0 && shown == "100.0%" {
        "99.9%".to_string()
    } else {
        shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cleanup removes exactly the names the per-function layout writes.
    #[test]
    fn only_this_layouts_names_are_function_files() {
        let window = window_address("0x400000").expect("a window");
        for name in ["0x400500.c", "0x40ffff.c", "0x400500_2.c", "0x400500_10.c"] {
            assert!(is_function_file_name(window, name), "{name}");
        }
        for name in [
            "0x0400500.c", "0x400500_1.c", "0x400500_02.c", "0x400500_.c", "0x400500_a.c", "0X400500.c",
            "0x40050A.c", "0x10.c", "0x410000.c", "0x400500.c.bak", ".0x400500.c", "0x400500",
        ] {
            assert!(!is_function_file_name(window, name), "{name}");
        }
        assert_eq!(window_address("0x0"), Some(0));
        for name in ["0x10", "0x0400000", "0x", "0xg", "400000", "0X400000"] {
            assert_eq!(window_address(name), None, "{name}");
        }
        let mut taken = std::collections::BTreeSet::new();
        for _ in 0..3 {
            let path = unique_function_path(0x400500, &mut taken);
            let (dir, file) = path.rsplit_once('/').unwrap();
            let base = window_address(dir.trim_start_matches("funcs/")).unwrap();
            assert!(is_function_file_name(base, file), "{path}");
        }
    }
}
