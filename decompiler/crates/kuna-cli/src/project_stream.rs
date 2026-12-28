//! `kuna decompile-project --stream` — the **streamed** project export.
//!
//! ```text
//!   kuna decompile-project <binary> --stream [--jobs N] [-o DIR]
//! ```
//!
//! A non-stream export writes nothing until the last function is decompiled, so
//! an agent studying a large binary waits out the whole run before it can read a
//! line of C.  A streamed export writes the folder as it goes, entry-point-first:
//!
//! * before the load — `README.md` and `.streaming` (phase `loading`), and
//!   nothing else, so a previous export's `.c`/`.h`/`.asm` survive a failed load;
//! * once the program is loaded — the four artifacts plus `index.jsonl` are
//!   created and the image entry point and `main` become the scheduler's opening
//!   frontier as SEEDS, ahead of everything else;
//! * then the decompile (a worker pool at `--jobs N`, the main thread at
//!   `--jobs 1`), the `.asm` sweep and the writer run concurrently, each function
//!   appended to the `.c` and then announced in `index.jsonl`;
//! * finally the type block, the `.h`, the `.asm` tails and the README are
//!   written and `.streaming` is removed.
//!
//! Order is the deliberate difference from a non-stream run: the `.c` is in
//! DECOMPILE order (seeds, their callees breadth-first, then the remaining
//! targets address-ordered) and `index.jsonl` is the address-to-offset index that
//! replaces it.  The function SET is identical.
//!
//! The resumable sweep, the `.asm` tails and the README renderers live in
//! `kuna_console::project_stream` / `kuna_console::project`; this module is the
//! orchestration — the scheduler, the writer and the timeline.
//!
//! `--progress` keeps the status file, the README and the feed but none of the
//! above order: [`progress`] runs the non-stream export and reports on it.

mod progress;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kuna_console::engine::{ConsoleProgram, EntrySelector, FunctionEntry};
use kuna_console::project::{
    build_c, build_data, build_header_with_names, collect_dat_addrs, decompile_pulled, render_c, render_function_file, render_readme,
    render_readme_streaming, deferred_callwide_header, validate_callwide_header, AsmPhase, BatchOutcome, DecompileOptions, FuncResult, ReadmeCounts,
    DatNames, GlobalAliasNames, ReadmeFacts, ReadmeLayout, StreamPhase, StreamProgress,
};
use kuna_console::kuna_asmscope::{referenced_names, selection_spans, TailScope};
use kuna_console::project_stream::{
    asm_header_lines, asm_labels_from_entries, render_data_tail, render_selection_data_tail,
    render_variables_section, AsmSweep,
};
use kuna_decomp::decompile_drive::{print_c_recompile_prelude, print_c_types};
use kuna_sleigh::loadimage::section_flags;

use crate::decompile_all::{
    flatten_targets, load_program, pool_config, resolve_targets, Args, DriverDefaults,
};
use crate::decompile_project::{clear_function_files, unique_function_path, CLayout, FunctionFiles};
use crate::jobs::{self, ChunkSource, TargetSpec};
use crate::jsonfmt::{dumps_compact, Json};

/// The status file, present only while an export is running.
const STATUS_FILE: &str = ".streaming";
pub(crate) const INDEX_FILE: &str = "index.jsonl";
const README_FILE: &str = "README.md";

/// How long the writer waits for a result before going round its clock again.
const TICK: Duration = Duration::from_millis(500);
/// How often the load clock looks at whether the load has finished.
const CLOCK_GRANULARITY: Duration = Duration::from_millis(100);
/// How often the running README is rewritten, when the counts moved.
const README_EVERY: Duration = Duration::from_secs(5);
/// The `.h` rewrite back-off: never more often than this, and at least this
/// seldom once the prototype count stops doubling.
const HEADER_MIN: Duration = Duration::from_secs(2);
const HEADER_MAX: Duration = Duration::from_secs(60);

/// One sweep step's budget when the sweep has a thread to itself (`--jobs N`).
/// Only a flush rhythm: it decides how often a reader sees the `.asm` grow.
const SWEEP_STEP_BYTES: u64 = 4 * 1024 * 1024;
/// How many interleaved steps the serial (`--jobs 1`) sweep is cut into, and the
/// floor under one step.  The `.asm` therefore completes within the first
/// `SWEEP_STEPS` decompile batches rather than at the end of the run.
const SWEEP_STEPS: u64 = 16;
const MIN_SWEEP_STEP_BYTES: u64 = 1024 * 1024;
/// The serial interleave's decompile batch, growing from one function (so the
/// first `.c` block lands immediately) to this ceiling.
const SERIAL_BATCH_MAX: usize = 64;
const SERIAL_BATCH_GROWTH: usize = 8;
/// Targets below which the `--jobs auto` hint is noise: a handful of functions
/// is not a run anyone would parallelise.
const SERIAL_HINT_MIN: usize = 32;
const CALLWIDE_PENDING_RECORDS: usize = 16_384;
const CALLWIDE_PENDING_CODE_BYTES: usize = 64 * 1024 * 1024;

/// What a producer reports when all it saw was its channel close — the writer's
/// own error is what the run reports whenever it has one.
const WRITER_STOPPED: &str = "the streaming writer stopped early";

/// Which of the two exports that report while they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamMode {
    /// `--stream`: the artifacts are written as the run goes, the `.c` in
    /// decompile order and readable while it fills.
    Stream,
    /// `--progress`: the non-stream export's artifacts, written at the end,
    /// behind a live feed — reproducible under `--jobs N` wherever the
    /// non-stream export is.
    Progress,
}

impl StreamMode {
    fn readme(self) -> ReadmeLayout {
        match self {
            Self::Stream => ReadmeLayout::Streamed,
            Self::Progress => ReadmeLayout::Progress,
        }
    }
}

/// Where the export writes and what it calls itself.
struct Layout {
    binary_path: PathBuf,
    path_label: String,
    file_name: String,
    out_dir: PathBuf,
    /// (kuna #1978) `--functions`/`--addr` narrowed the export, so its `.asm`
    /// sweeps only the selected code, once the decompile has decoded it.
    selection: bool,
    /// (issue #1971) `--layout per-function`: one file per function under
    /// `funcs/` instead of `<name>.c`.
    per_function: bool,
}

impl Layout {
    /// Resolve the output folder.  The binary has to exist first: a typo'd path
    /// must fail the way the non-stream export fails it, before a folder, a
    /// status file or a README is created anywhere.
    fn resolve(args: &Args, output: Option<&str>, c_layout: CLayout) -> Result<Self, String> {
        let binary_path = std::fs::canonicalize(&args.binary)
            .map_err(|_| format!("binary not found: {}", args.binary))?;
        let file_name = binary_path
            .file_name()
            .ok_or_else(|| format!("binary has no file name: {}", args.binary))?
            .to_string_lossy()
            .into_owned();
        let out_dir = match output {
            Some(dir) => PathBuf::from(dir),
            None => binary_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(format!("{file_name}.kuna")),
        };
        Ok(Self {
            path_label: binary_path.display().to_string(),
            binary_path,
            file_name,
            out_dir,
            selection: !args.addrs.is_empty() || args.names.is_some(),
            per_function: c_layout == CLayout::PerFunction,
        })
    }
}

/// `.streaming`, as a value.  The one place a reader learns how far along the
/// export is, and the only artifact that is removed rather than finished.
#[derive(Debug, Clone)]
struct StreamStatus {
    phase: StreamPhase,
    pid: u32,
    started: Instant,
    started_at: u64,
    last_result: Instant,
    jobs: usize,
    /// Seed functions the scheduler started from; `0` means no seed was a
    /// target, so the order degenerates to address order.
    seeds: usize,
    total: Option<usize>,
    done: usize,
    failed: usize,
    c_bytes: u64,
    asm: AsmPhase,
    error: Option<String>,
    /// Whether this run has created the artifacts yet — not a `.streaming`
    /// field, only what the README needs to know before it inventories files
    /// that may not exist.
    artifacts: bool,
}

impl StreamStatus {
    fn new(jobs: usize) -> Self {
        let now = Instant::now();
        Self {
            phase: StreamPhase::Loading,
            pid: std::process::id(),
            started: now,
            started_at: unix_now(),
            last_result: now,
            jobs,
            seeds: 0,
            total: None,
            done: 0,
            failed: 0,
            c_bytes: 0,
            asm: AsmPhase::Pending,
            error: None,
            artifacts: false,
        }
    }

    fn progress(&self) -> StreamProgress {
        StreamProgress {
            phase: self.phase,
            jobs: self.jobs,
            total: self.total,
            done: self.done,
            failed: self.failed,
            asm: self.asm,
            error: self.error.clone(),
            elapsed_s: self.started.elapsed().as_secs(),
            artifacts: self.artifacts,
        }
    }

    fn to_json(&self) -> Json {
        let num = |v: u64| Json::Number(v.to_string());
        let count = |v: Option<usize>| match v {
            Some(v) => Json::Number(v.to_string()),
            None => Json::Null,
        };
        Json::Object(vec![
            ("schema".into(), num(1)),
            ("phase".into(), Json::Str(self.phase.as_str().into())),
            ("pid".into(), num(u64::from(self.pid))),
            ("started_at".into(), num(self.started_at)),
            ("updated_at".into(), num(unix_now())),
            ("elapsed_s".into(), num(self.started.elapsed().as_secs())),
            ("jobs".into(), num(self.jobs as u64)),
            ("seeds".into(), num(self.seeds as u64)),
            ("functions_total".into(), count(self.total)),
            ("functions_done".into(), num(self.done as u64)),
            ("functions_failed".into(), num(self.failed as u64)),
            ("seconds_since_last_result".into(), num(self.last_result.elapsed().as_secs())),
            ("c_bytes".into(), num(self.c_bytes)),
            ("asm".into(), Json::Str(self.asm.as_str().into())),
            (
                "error".into(),
                self.error.clone().map_or(Json::Null, Json::Str),
            ),
        ])
    }
}

/// Everything both the writer thread and the main thread report from.
struct Shared {
    facts: ReadmeFacts,
    status: StreamStatus,
}

/// The run's stop signal.
///
/// The writer thread owns every artifact a reader polls, so when it dies the
/// producers have to stop at the function they are on instead of decompiling
/// the rest of the binary into a closed channel — on a 392,814-function image
/// that is hours of full-rate work nobody will ever read.
#[derive(Default)]
struct Abort {
    stopped: AtomicBool,
    /// The writer's own error, which is the run's real cause; a producer only
    /// ever sees its channel close.
    error: Mutex<Option<String>>,
}

impl Abort {
    fn stop(&self, error: Option<String>) {
        if let Some(error) = error {
            let mut slot = self.error.lock().unwrap_or_else(|e| e.into_inner());
            slot.get_or_insert(error);
        }
        self.stopped.store(true, Ordering::SeqCst);
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// Why the run is stopping, preferring the writer's own message.
    fn reason(&self) -> String {
        self.error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| WRITER_STOPPED.to_string())
    }
}

/// The run as every thread sees it: the status value, the stop signal, and the
/// folder they all report into.
struct StreamRun {
    dir: PathBuf,
    readme: ReadmeLayout,
    state: Mutex<Shared>,
    /// Shared with the scheduler, so a pool thread stops pulling chunks.
    abort: Arc<Abort>,
    /// Workers the pool actually spawned: `--jobs` asks, the memory trim
    /// answers, and `.streaming` reports what is running once the pool opens.
    /// Until then it is the request, which is all there is to report.
    workers: AtomicUsize,
    /// Has a failed publish of `.streaming` / of the README already been
    /// reported?  One line per FILE per outage: the two are written on
    /// different clocks, so one flag would let a README-only outage re-warn
    /// every time the status file went out fine.
    status_warned: AtomicBool,
    readme_warned: AtomicBool,
    /// Has this run truncated an artifact of its own yet?  Until it has, a
    /// failure must leave the folder as it found it.
    artifacts: AtomicBool,
}

impl StreamRun {
    fn new(dir: PathBuf, readme: ReadmeLayout, facts: ReadmeFacts, jobs: usize) -> Self {
        Self {
            dir,
            readme,
            state: Mutex::new(Shared { facts, status: StreamStatus::new(jobs) }),
            abort: Arc::new(Abort::default()),
            workers: AtomicUsize::new(jobs),
            status_warned: AtomicBool::new(false),
            readme_warned: AtomicBool::new(false),
            artifacts: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The facts and the status as a reader sees them — `jobs` reporting the
    /// workers the pool really spawned, or, until it opens, the number asked
    /// for.
    fn snapshot(&self) -> (ReadmeFacts, StreamStatus) {
        let shared = self.lock();
        let mut status = shared.status.clone();
        status.jobs = self.workers.load(Ordering::SeqCst);
        status.artifacts = self.artifacts.load(Ordering::SeqCst);
        (shared.facts.clone(), status)
    }

    fn publish_status(&self) -> Result<(), String> {
        let text = format!("{}\n", dumps_compact(&self.snapshot().1.to_json()));
        write_atomic(&self.dir.join(STATUS_FILE), text.as_bytes())
    }

    fn publish_readme(&self) -> Result<(), String> {
        let (facts, status) = self.snapshot();
        write_atomic(
            &self.dir.join(README_FILE),
            render_readme_streaming(&facts, &status.progress(), self.readme).as_bytes(),
        )
    }

    /// The clock's publishes.  `.streaming` and the running README report on the
    /// export rather than being it, so a failed one warns once and is retried on
    /// the next tick instead of ending an otherwise healthy run — the `.c`, the
    /// `index.jsonl` and the `.h` are the export, and those stay fatal.
    fn publish_progress(&self, readme: bool) {
        warn_once(&self.status_warned, self.publish_status());
        if readme {
            warn_once(&self.readme_warned, self.publish_readme());
        }
    }

    fn set_asm_phase(&self, phase: AsmPhase) {
        self.lock().status.asm = phase;
    }

    fn fail(&self, error: &str) {
        let mut shared = self.lock();
        shared.status.phase = StreamPhase::Failed;
        shared.status.error = Some(error.to_string());
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Report one file's publish failure the first time it happens, and again only
/// once THAT file has been written successfully since — an outage that lasts an
/// hour is one line, not one line per tick of it.
fn warn_once(warned: &AtomicBool, published: Result<(), String>) {
    match published {
        Ok(()) => warned.store(false, Ordering::SeqCst),
        Err(e) => {
            if !warned.swap(true, Ordering::SeqCst) {
                eprintln!("[kuna --stream] warning: {e}; retrying on the next tick");
            }
        }
    }
}

/// Where [`write_atomic`] stages `path`: beside it, so the rename is within one
/// filesystem, and carrying this process's pid so two exports into one folder
/// cannot fight over the same temp name.
fn temp_path(path: &Path) -> PathBuf {
    let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    path.with_file_name(format!("{name}.kuna-tmp.{}", std::process::id()))
}

/// Replace `path` in one step: a reader polling the status file or the README
/// must never see a half-written one.  A failed rename takes the staged file
/// with it — the folder an agent reads is no place to leave debris.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temp = temp_path(path);
    std::fs::write(&temp, bytes).map_err(|e| format!("cannot write {}: {e}", temp.display()))?;
    std::fs::rename(&temp, path).map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        format!("cannot replace {}: {e}", path.display())
    })
}

/// Refuse to stream into a folder another live export is streaming into: the
/// second run truncates the first's `.c` and `index.jsonl` mid-flight, which
/// silently invalidates every offset a reader has taken from them.
fn refuse_a_live_export(dir: &Path) -> Result<(), String> {
    // /proc is how liveness is checked, so elsewhere the folder is the user's
    // to manage.
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    let Ok(status) = std::fs::read_to_string(dir.join(STATUS_FILE)) else { return Ok(()) };
    let Some(pid) = json_number(&status, "pid") else { return Ok(()) };
    if pid == u64::from(std::process::id()) || !Path::new(&format!("/proc/{pid}")).exists() {
        return Ok(());
    }
    Err(format!(
        "a streamed export (pid {pid}) is already writing {dir}: two exports into one folder \
         truncate each other's .c. Wait for it, or pass -o to export somewhere else — or \
         delete {dir}/{STATUS_FILE} if that process is gone.",
        dir = dir.display()
    ))
}

/// The value of a compact-JSON number field, for the one field this module has
/// to read back out of a status file it did not write.
fn json_number(line: &str, key: &str) -> Option<u64> {
    let at = line.find(&format!("\"{key}\":"))? + key.len() + 3;
    let digits: String = line[at..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

// --- the scheduler -----------------------------------------------------------

/// The dynamic, result-steered work order that replaces the static
/// longest-first plan in stream mode.
///
/// A function's callee hints ([`FuncResult::callee_hints`]) come back with its
/// result, so the frontier deepens as the export runs: the seeds first, then
/// what they call, and only then the rest of the target list in address order.
/// Hints are intersected with the RESOLVED TARGETS, never the inventory — an
/// `--addr`/`--functions` export must not expand to callees it was not asked for.
pub(crate) struct Scheduler {
    state: Mutex<SchedState>,
    by_addr: BTreeMap<u64, usize>,
    total: usize,
    jobs: usize,
    chunk: Option<usize>,
    abort: Arc<Abort>,
}

struct SchedState {
    frontier: VecDeque<usize>,
    /// Is this target already sitting in the frontier?  Without it a function
    /// with many callers is queued once per caller, which inflates the frontier
    /// length the chunk size reads and makes a drained frontier look deep.
    queued: Vec<bool>,
    cursor: usize,
    claimed: Vec<bool>,
    claimed_count: usize,
}

/// The frontier is followed closely while it is thin, so the order stays
/// entry-point-first; the address-order fallback is the bulk of a large export
/// and goes out in full chunks, because every chunk costs a spec write, a pipe
/// assignment, a result file and an ack.
const FRONTIER_CHUNK_THIN: usize = 4;
const CHUNK_MAX: usize = 64;

impl Scheduler {
    fn new(specs: &[TargetSpec], jobs: usize, chunk: Option<usize>, abort: Arc<Abort>) -> Self {
        let mut by_addr = BTreeMap::new();
        for (i, spec) in specs.iter().enumerate() {
            by_addr.entry(spec.addr).or_insert(i);
        }
        Self {
            state: Mutex::new(SchedState {
                frontier: VecDeque::new(),
                queued: vec![false; specs.len()],
                cursor: 0,
                claimed: vec![false; specs.len()],
                claimed_count: 0,
            }),
            by_addr,
            total: specs.len(),
            jobs: jobs.max(1),
            chunk,
            abort,
        }
    }

    /// The target index at `addr`, if this export selected it.
    fn index_of(&self, addr: u64) -> Option<usize> {
        self.by_addr.get(&addr).copied()
    }

    /// Put `indices` at the head of the frontier, in order.
    fn seed(&self, indices: &[usize]) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for (n, &i) in indices.iter().enumerate() {
            state.frontier.insert(n, i);
            state.queued[i] = true;
        }
    }

    /// One target, frontier first — the serial loop's pull.
    fn claim_one(&self) -> Option<usize> {
        if self.abort.stopped() {
            return None;
        }
        self.next_chunk_of(1, 1).map(|c| c[0])
    }

    /// File every callee hint that names an unclaimed, unqueued target.
    fn on_results(&self, results: &[FuncResult]) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for r in results {
            for hint in &r.callee_hints {
                let Some(i) = self.by_addr.get(hint).copied() else { continue };
                if !state.claimed[i] && !state.queued[i] {
                    state.queued[i] = true;
                    state.frontier.push_back(i);
                }
            }
        }
    }

    #[cfg(test)]
    fn claimed_all(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.claimed_count >= self.total
    }

    #[cfg(test)]
    fn frontier_len(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).frontier.len()
    }

    fn next_chunk_of(&self, frontier_k: usize, cursor_k: usize) -> Option<Vec<usize>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        while out.len() < frontier_k {
            let Some(i) = state.frontier.pop_front() else { break };
            state.queued[i] = false;
            if !state.claimed[i] {
                state.claimed[i] = true;
                state.claimed_count += 1;
                out.push(i);
            }
        }
        // Only when the frontier had nothing left: a short frontier chunk goes
        // out as it is, so the hints a worker is about to return still lead.
        if out.is_empty() {
            while out.len() < cursor_k && state.cursor < self.total {
                let i = state.cursor;
                state.cursor += 1;
                if !state.claimed[i] {
                    state.claimed[i] = true;
                    state.claimed_count += 1;
                    out.push(i);
                }
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// `(frontier chunk, address-cursor chunk)`.
    fn chunk_sizes(&self) -> (usize, usize) {
        if let Some(fixed) = self.chunk {
            let fixed = fixed.max(1);
            return (fixed, fixed);
        }
        let thin = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.frontier.len() < 8 * self.jobs
        };
        (if thin { FRONTIER_CHUNK_THIN } else { CHUNK_MAX }, CHUNK_MAX)
    }
}

impl ChunkSource for Scheduler {
    fn next_chunk(&self) -> Option<Vec<usize>> {
        // A stopped run hands out no more work: each pool thread finishes the
        // chunk it is on and leaves.
        if self.abort.stopped() {
            return None;
        }
        let (frontier, cursor) = self.chunk_sizes();
        self.next_chunk_of(frontier, cursor)
    }
}

// --- the writer --------------------------------------------------------------

/// Owns `<name>.c`, `<name>.h`, `index.jsonl`, `README.md` and `.streaming`.
///
/// A function's `.c` block is appended with ONE write and only then announced in
/// `index.jsonl`, which is what makes a line there the proof its block is whole.
/// Blocks are never rewritten, so an offset a reader took stays valid; the two
/// whole-file artifacts are replaced atomically.
struct ProjectWriter {
    dir: PathBuf,
    file_name: String,
    prelude: String,
    /// `<name>.c`; `None` in a per-function export, which writes `files`.
    c: Option<File>,
    files: Option<FunctionFiles>,
    /// The per-function paths already given out.
    paths: BTreeSet<String>,
    index: File,
    c_bytes: u64,
    seq: usize,
    /// One per finished target, with the code dropped — what the `.h`, the
    /// `.asm` variables section and the final README are built from.
    records: Vec<FuncResult>,
    global_alias_names: GlobalAliasNames,
    callwide: bool,
    selected_entries: BTreeSet<u64>,
    pending: Vec<FuncResult>,
    pending_code_bytes: usize,
    bodies: usize,
    errors: Vec<String>,
    dat: DatNames,
    /// (kuna #1978) What a narrowed export's data tail keeps, gathered while
    /// each body is still in hand; `None` for a whole-image export.
    names: Option<BTreeSet<String>>,
    protos: usize,
    protos_at_last_header: usize,
    last_status: Instant,
    last_header: Instant,
    last_readme: Instant,
    last_readme_done: usize,
}

impl ProjectWriter {
    /// Truncate and create the streamed artifacts.  Called only once the load,
    /// the language check and the target set have all succeeded — before that a
    /// previous export's artifacts are still the best answer in the folder.
    fn create(layout: &Layout, prelude: String, selected_entries: BTreeSet<u64>) -> Result<Self, String> {
        let dir = layout.out_dir.clone();
        let file_name = layout.file_name.clone();
        let (c, files, c_bytes) = if layout.per_function {
            clear_function_files(&dir, &file_name)?;
            (None, Some(FunctionFiles::default()), 0)
        } else {
            let mut c = create(&dir.join(format!("{file_name}.c")))?;
            c.write_all(format!("#include \"{file_name}.h\"\n\n").as_bytes())
                .map_err(|e| format!("cannot write {file_name}.c: {e}"))?;
            (Some(c), None, format!("#include \"{file_name}.h\"\n\n").len() as u64)
        };
        let index = create(&dir.join(INDEX_FILE))?;
        let now = Instant::now();
        let writer = Self {
            dir,
            file_name,
            prelude,
            c,
            files,
            paths: BTreeSet::new(),
            index,
            c_bytes,
            seq: 0,
            records: Vec::new(),
            global_alias_names: GlobalAliasNames::default(),
            callwide: false,
            selected_entries,
            pending: Vec::new(),
            pending_code_bytes: 0,
            bodies: 0,
            errors: Vec::new(),
            dat: DatNames::new(),
            names: layout.selection.then(BTreeSet::new),
            protos: 0,
            protos_at_last_header: 0,
            last_status: now,
            last_header: now,
            last_readme: now,
            last_readme_done: 0,
        };
        writer.write_header(None)?;
        Ok(writer)
    }

    /// Append one finished function: its `.c` block, then its `index.jsonl`
    /// line, then the compact record the tail artifacts are built from.
    fn append(&mut self, r: FuncResult, run: &StreamRun) -> Result<(), String> {
        if self.callwide || !r.callwide_prototypes.is_empty() {
            let unresolved = deferred_callwide_header(
                &self.prelude, "", self.records.iter().chain(&self.pending).chain(std::iter::once(&r)),
                &self.selected_entries,
            )?;
            if !unresolved.is_empty() {
                let bytes = r.code.as_ref().map_or(0, String::len);
                let total = self.pending_code_bytes.checked_add(bytes)
                    .ok_or_else(|| "callwide export: pending stream exceeds its byte bound".to_string())?;
                if self.pending.len() >= self.selected_entries.len().min(CALLWIDE_PENDING_RECORDS) || total > CALLWIDE_PENDING_CODE_BYTES {
                    return Err("callwide export: pending stream exceeds its record or byte bound".into());
                }
                self.pending_code_bytes = total;
                self.pending.push(r);
                self.callwide = true;
                return Ok(());
            }
        }
        self.callwide |= !r.callwide_prototypes.is_empty();
        self.pending_code_bytes = 0;
        for held in std::mem::take(&mut self.pending) {
            self.publish(held, run)?;
        }
        self.publish(r, run)
    }

    fn finish_pending(&self) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        validate_callwide_header(&self.prelude, "", self.records.iter().chain(&self.pending))?;
        Err("callwide export: selected producer did not resolve pending stream contracts".into())
    }

    fn publish(&mut self, mut r: FuncResult, run: &StreamRun) -> Result<(), String> {
        let line = match (&mut self.c, &mut self.files) {
            (Some(c), _) => {
                let block = render_c(std::slice::from_ref(&r));
                c.write_all(block.as_bytes())
                    .map_err(|e| format!("cannot append to {}.c: {e}", self.file_name))?;
                let offset = self.c_bytes;
                self.c_bytes += block.len() as u64;
                index_line(self.seq, &r, IndexSpan::C(Some((offset, block.len()))))
            }
            (None, Some(files)) => {
                let path = unique_function_path(r.address, &mut self.paths);
                let text = render_function_file(&self.file_name, &r);
                files.write(&self.dir, &path, &text)?;
                self.c_bytes += text.len() as u64;
                index_line(self.seq, &r, IndexSpan::File(Some(&path)))
            }
            (None, None) => unreachable!("a project writer writes the .c or the function files"),
        };
        self.dat.extend(collect_dat_addrs(std::slice::from_ref(&r)));
        if let Some(names) = &mut self.names {
            referenced_names(std::slice::from_ref(&r), names);
        }
        self.index
            .write_all(line.as_bytes())
            .map_err(|e| format!("cannot append to {INDEX_FILE}: {e}"))?;
        self.seq += 1;

        if let Some(error) = &r.error {
            self.errors.push(error.clone());
        }
        if r.proto.is_some() {
            self.protos += 1;
        }
        let failed = r.error.is_some();
        self.bodies += usize::from(r.code.is_some());
        self.global_alias_names.observe(&r);
        r.code = None;
        r.line_mappings.clear();
        r.aliases.clear();
        r.callee_hints.clear();
        r.object_location = None;
        self.records.push(r);

        let mut shared = run.lock();
        shared.status.done += 1;
        shared.status.failed += usize::from(failed);
        shared.status.c_bytes = self.c_bytes;
        shared.status.last_result = Instant::now();
        Ok(())
    }

    /// The clock-driven half — driven by TIME, not by results, so a run whose
    /// functions land in bursts still reports at a steady rate: the status file
    /// every tick, the README when the counts have moved, the `.h` on a doubling
    /// back-off.
    fn tick(&mut self, run: &StreamRun) -> Result<(), String> {
        if self.last_status.elapsed() < TICK {
            return Ok(());
        }
        let done = run.lock().status.done;
        let readme = done != self.last_readme_done && self.last_readme.elapsed() >= README_EVERY;
        run.publish_progress(readme);
        self.last_status = Instant::now();
        if readme {
            self.last_readme = Instant::now();
            self.last_readme_done = done;
        }
        let doubled = self.protos >= self.protos_at_last_header.saturating_mul(2).max(1);
        let since = self.last_header.elapsed();
        if since >= HEADER_MIN && (doubled || since >= HEADER_MAX) {
            self.write_header(None)?;
            self.protos_at_last_header = self.protos;
            self.last_header = Instant::now();
        }
        Ok(())
    }

    /// The data definitions, once every function is in: after the functions of
    /// `<name>.c`, or as that file in a per-function export.
    fn write_data(&mut self, data: &str) -> Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }
        match &mut self.c {
            Some(c) => c.write_all(data.as_bytes()).map_err(|e| format!("cannot append to {}.c: {e}", self.file_name)),
            None => {
                let text = build_c(&self.file_name, &[]) + data;
                write_atomic(&self.dir.join(format!("{}.c", self.file_name)), text.as_bytes())
            }
        }
    }

    /// `<name>.h`.  `types` is `None` until the run finishes: the user-defined
    /// type block is a whole-program artifact the decompile itself produces, so
    /// a mid-run `.h` says so rather than declaring half of it.
    fn write_header(&self, types: Option<&str>) -> Result<(), String> {
        let types =
            types.unwrap_or("/* pending until the export completes */\n");
        let text = build_header_with_names(&self.file_name, &self.prelude, types, &self.records, &self.global_alias_names)?;
        write_atomic(&self.dir.join(format!("{}.h", self.file_name)), text.as_bytes())
    }
}

fn create(path: &Path) -> Result<File, String> {
    File::create(path).map_err(|e| format!("cannot create {}: {e}", path.display()))
}

/// Where an `index.jsonl` line says a function's C is.
pub(crate) enum IndexSpan<'a> {
    /// The exact span of the `.c` its block occupies (`c_offset`, `c_len`).
    C(Option<(u64, usize)>),
    /// Its per-function file, relative to the export folder (`path`).
    File(Option<&'a str>),
}

/// One `index.jsonl` line: what the function is, and where its C is — `null` in
/// a feed line written before the C exists.
pub(crate) fn index_line(seq: usize, r: &FuncResult, span: IndexSpan) -> String {
    let num = |v: u64| Json::Number(v.to_string());
    let mut fields = vec![
        ("seq".into(), num(seq as u64)),
        ("name".into(), Json::Str(r.name.clone())),
        ("addr".into(), Json::Str(format!("0x{:x}", r.address))),
        ("size".into(), Json::Number(r.size.to_string())),
    ];
    match span {
        IndexSpan::C(span) => {
            let (offset, len) = match span {
                Some((offset, len)) => (num(offset), num(len as u64)),
                None => (Json::Null, Json::Null),
            };
            fields.push(("c_offset".into(), offset));
            fields.push(("c_len".into(), len));
        }
        IndexSpan::File(path) => {
            fields.push(("path".into(), path.map_or(Json::Null, |path| Json::Str(path.into()))));
        }
    }
    fields.push(("error".into(), r.error.clone().map_or(Json::Null, Json::Str)));
    crate::android_calls::extend(&mut fields, r.android_calls.as_deref());
    format!("{}\n", dumps_compact(&Json::Object(fields)))
}

/// The address-ordered index of a finished export: `results` in the `.c`'s
/// order, with each block's span, or with its file when `paths` are given.
pub(crate) fn final_index(results: &[FuncResult], file_name: &str, paths: Option<&[String]>) -> String {
    let mut index = String::new();
    let mut offset = format!("#include \"{file_name}.h\"\n\n").len() as u64;
    for (seq, r) in results.iter().enumerate() {
        let span = match paths {
            Some(paths) => IndexSpan::File(Some(&paths[seq])),
            None => {
                let len = render_c(std::slice::from_ref(r)).len();
                let span = IndexSpan::C(Some((offset, len)));
                offset += len as u64;
                span
            }
        };
        index.push_str(&index_line(seq, r, span));
    }
    index
}

// --- the export --------------------------------------------------------------

/// `kuna decompile-project --stream`: the whole timeline.
pub(crate) fn run(
    args: &Args,
    output: Option<&str>,
    mode: StreamMode,
    c_layout: CLayout,
) -> Result<crate::decompile_project::ProjectCompletion, String> {
    let layout = Layout::resolve(args, output, c_layout)?;
    refuse_a_live_export(&layout.out_dir)?;
    // A previous export's README is the only file in the folder that says which
    // binary the artifacts around it describe.  This run replaces it at t=0 and
    // puts it back byte for byte if it fails before truncating anything.
    let prior_readme = std::fs::read(layout.out_dir.join(README_FILE)).ok();
    std::fs::create_dir_all(&layout.out_dir)
        .map_err(|e| format!("cannot create {}: {e}", layout.out_dir.display()))?;
    let run = StreamRun::new(
        layout.out_dir.clone(),
        mode.readme(),
        ReadmeFacts {
            selection: layout.selection,
            per_function: layout.per_function,
            ..ReadmeFacts::pending(&layout.binary_path, &layout.path_label, &layout.file_name)
        },
        args.jobs.max(1),
    );

    // The two t=0 writes are fatal: they are the proof the folder can be written
    // at all, and there is no next tick to retry them on yet.
    let opened = run.publish_status().and_then(|()| run.publish_readme());
    let exported = opened.and_then(|()| match mode {
        StreamMode::Stream => export(args, &layout, &run),
        StreamMode::Progress => progress::export(args, output, c_layout, &layout, &run),
    });
    match exported {
        Ok(summary) => Ok(summary),
        Err(error) => {
            run.fail(&error);
            let _ = run.publish_status();
            match prior_readme {
                Some(bytes) if !run.artifacts.load(Ordering::SeqCst) => {
                    let _ = write_atomic(&layout.out_dir.join(README_FILE), &bytes);
                }
                _ => {
                    let _ = run.publish_readme();
                }
            }
            Err(error)
        }
    }
}

fn export(
    args: &Args,
    layout: &Layout,
    run: &StreamRun,
) -> Result<crate::decompile_project::ProjectCompletion, String> {
    let load_started = Instant::now();
    let mut prog = load_with_heartbeat(args, run)?;
    prog.use_linkage_data_names();
    let load_seconds = load_started.elapsed().as_secs_f64();
    crate::decompile_all::arm_fn_budgets(&mut prog, args);
    if prog.arch().print().get_name() != "c-language" {
        return Err(format!(
            "project export is C-only in this release (got {}); use `kuna decompile` or \
             `kuna decompile-all --json` for other output languages",
            prog.arch().print().get_name()
        ));
    }
    let mut targets = resolve_targets(&prog, args)?;
    if targets.is_empty() {
        return Err(format!("no functions selected/discovered in {}", args.binary));
    }
    crate::interior::selections(&prog, args, &targets);
    // The scheduler's fallback cursor, the `.asm` labels and the reconciliation
    // all read one order, so the target list is sorted once here.
    targets.sort_by(|a, b| {
        a.addr.get_offset().cmp(&b.addr.get_offset()).then_with(|| a.name.cmp(&b.name))
    });
    let specs = flatten_targets(&targets);
    if args.jobs <= 1 && targets.len() > SERIAL_HINT_MIN {
        eprintln!("[kuna --stream] serial run; --jobs auto uses every core");
    }

    let scheduler = Scheduler::new(&specs, args.jobs, args.jobs_chunk, Arc::clone(&run.abort));
    let seeds = seed_indices(&prog, args, &scheduler);
    if seeds.is_empty() {
        eprintln!(
            "[kuna --stream] warning: neither the image entry point nor `main` is in this \
             export's target set, so functions are written in address order."
        );
    }
    scheduler.seed(&seeds);

    let prelude = print_c_recompile_prelude(prog.arch());
    // (kuna #1978) A selection's sweep covers the code its decompiles decode,
    // so it waits for them; only a whole-image sweep runs alongside.
    let mut sweep = (!layout.selection)
        .then(|| AsmSweep::new(&prog, &layout.file_name, asm_labels_from_entries(&prog, &targets)));
    // An image with no CODE section has nothing to sweep, so its `.asm` is final
    // before the first function is decompiled: `pending` means the sweep has not
    // started, and an agent waiting for `complete` must not wait for the export.
    if sweep.as_ref().is_some_and(AsmSweep::is_done) {
        run.set_asm_phase(AsmPhase::Complete);
    }
    // From here the folder is this run's: everything below truncates.
    run.artifacts.store(true, Ordering::SeqCst);
    let mut asm = BufWriter::new(create(&layout.out_dir.join(format!("{}.asm", layout.file_name)))?);
    asm.write_all(asm_header_lines(&prog, &layout.file_name).as_bytes())
        .map_err(|e| format!("cannot write {}.asm: {e}", layout.file_name))?;
    let selected_entries = if prog.arch().call_wide && specs.len() <= CALLWIDE_PENDING_RECORDS {
        specs.iter().map(|spec| spec.addr).collect()
    } else { BTreeSet::new() };
    let writer = ProjectWriter::create(layout, prelude.clone(), selected_entries)?;
    {
        let mut shared = run.lock();
        shared.facts = ReadmeFacts {
            selection: layout.selection,
            per_function: layout.per_function,
            ..ReadmeFacts::snapshot(&layout.binary_path, &layout.path_label, &layout.file_name, &prog)
        };
        shared.status.phase = StreamPhase::Decompiling;
        shared.status.total = Some(targets.len());
        shared.status.seeds = seeds.len();
        shared.status.last_result = Instant::now();
    }
    run.publish_progress(true);

    let (tx, rx) = mpsc::channel::<Vec<FuncResult>>();
    let opts = DecompileOptions {
        no_vars: false,
        want_proto: true,
        want_provenance: false,
        want_callee_hints: true,
        // The export's `.h` defines every type these bodies name, so they do
        // not carry the `structdefs` preamble — same decision as the
        // non-streamed export, taken in the same place.
        header_carries_types: true,
        park_recovered_proto: false,
        // A streamed run is never a single-target run: `--stream` and `--assert`
        // are exclusive precisely so an unqualified directive cannot bind to
        // every function of the export.
        single_target: false,
        want_tokens: false,
        want_pointer_arguments: false,
    };

    let (mut writer, (mut type_blocks, retries)) = std::thread::scope(
        |scope| -> Result<(ProjectWriter, (Vec<String>, jobs::Retries)), String> {
            let writing = scope.spawn(move || writer_loop(writer, rx, run));
            let produced = if args.jobs > 1 {
                let pooled = run_pooled(
                    args, layout, &prog, &specs, &scheduler, &tx, load_seconds, sweep.as_mut(),
                    &mut asm, run, scope,
                );
                drop(tx);
                pooled
            } else {
                let serial = run_serial(
                    &mut prog, &targets, &scheduler, &opts, &tx, sweep.as_mut(), &mut asm, run,
                );
                drop(tx);
                serial.map(|()| (Vec::new(), jobs::Retries::default()))
            };
            // The writer owns every artifact, so ITS error is why the run
            // stopped; a producer that only saw its channel close carries the
            // sentinel, and the writer is joined before either is propagated.
            let written = writing.join().map_err(|_| "the streaming writer panicked".to_string())?;
            match (produced, written) {
                (Ok(pooled), Ok(writer)) => Ok((writer, pooled)),
                (_, Err(writer)) => Err(writer),
                (Err(produced), Ok(_)) => Err(produced),
            }
        },
    )?;

    // Reconcile: every target owns exactly one record.  A chunk lost to a dead
    // worker already comes back as `error` records, so this only ever fires on a
    // scheduling gap — and it is written like any other function.  The
    // `finalizing` status goes out after them, so the last counts a reader sees
    // agree with README.md and index.jsonl.
    let seen: BTreeSet<u64> = writer.records.iter().map(|r| r.byte_address).collect();
    for spec in specs.iter().filter(|s| !seen.contains(&s.addr)) {
        writer.append(jobs::missing_result(spec), run)?;
    }
    run.lock().status.phase = StreamPhase::Finalizing;
    run.publish_progress(false);
    jobs::warn_about_streamed_anomalies(&writer.errors, args.max_fn_seconds, retries);
    let mut tail_scope = writer.names.take().map(|names| TailScope { names, ..TailScope::default() });
    if let Some(scope) = tail_scope.as_mut() {
        let labels = asm_labels_from_entries(&prog, &targets);
        let spans = selection_spans(&prog, &writer.records);
        let mut selected = AsmSweep::over(&prog, &layout.file_name, labels, spans);
        sweep_to_end(&prog, &mut selected, &mut asm, run)
            .map_err(|e| format!("cannot write {}.asm: {e}", layout.file_name))?;
        scope.operands = selected.take_operands();
    }

    // The parent is one more type shard: its own factory holds whatever the load
    // interned, and at `--jobs 1` everything the serial loop did.
    type_blocks.push(print_c_types(prog.arch_mut()));
    let types = jobs::merge_type_definitions(&type_blocks, jobs::STREAM_TAG);
    writer.write_header(Some(&types))?;
    let data = build_data(
        &prog, &writer.prelude, &types, &writer.records, Some(&writer.global_alias_names), layout.selection,
    );
    writer.write_data(&data)?;
    asm.write_all(render_variables_section(&writer.records).as_bytes())
        .and_then(|()| {
            let tail = match &tail_scope {
                Some(scope) => render_selection_data_tail(&prog, &writer.dat, scope),
                None => render_data_tail(&prog, &writer.dat),
            };
            asm.write_all(tail.as_bytes())
        })
        .and_then(|()| asm.flush())
        .map_err(|e| format!("cannot write {}.asm: {e}", layout.file_name))?;

    let counts = ReadmeCounts::of(&writer.records);
    let facts = ReadmeFacts { data: !data.is_empty(), ..run.lock().facts.clone() };
    write_atomic(
        &layout.out_dir.join(README_FILE),
        render_readme(&facts, Some(counts), ReadmeLayout::Streamed).as_bytes(),
    )?;
    // A `.streaming` left behind means "killed" to every reader, so failing to
    // remove it is a failed export, not a detail.
    let status = layout.out_dir.join(STATUS_FILE);
    std::fs::remove_file(&status)
        .map_err(|e| format!("cannot remove {}: {e}", status.display()))?;

    let single = format!("{}.c", layout.file_name);
    let mut files: Vec<String> = writer
        .files
        .as_ref()
        .map(|files| {
            let (name, size) = files.summary();
            format!("{name} ({size})")
        })
        .into_iter()
        .collect();
    files.extend(
        [
            single.clone(),
            format!("{}.h", layout.file_name),
            format!("{}.asm", layout.file_name),
            README_FILE.to_string(),
            INDEX_FILE.to_string(),
        ]
        .iter()
        .filter(|name| !layout.per_function || !data.is_empty() || **name != single)
        .map(|name| {
            let size = std::fs::metadata(layout.out_dir.join(name)).map(|m| m.len()).unwrap_or(0);
            format!("{name} ({size} bytes)")
        }),
    );
    let files = files.join(", ");
    let whole = args.addrs.is_empty() && args.names.is_none();
    let coverage = whole.then(|| kuna_console::kuna_coverage::Code::of(&prog).measure_results(&writer.records));
    Ok(crate::decompile_project::ProjectCompletion {
        summary: format!(
            "wrote {}: {files}; functions: {} ok, {} failed{}{}\n",
            layout.out_dir.display(),
            counts.ok,
            counts.failed,
            crate::decompile_project::bad_instruction_clause(&writer.records),
            crate::decompile_project::coverage_clause(coverage.as_ref())
        ),
        error: BatchOutcome::new(counts.total, writer.bodies).all_failed_error(&args.binary),
    })
}

/// Load the program while the status file keeps ticking.
///
/// The load is the longest single wait in a large export — 96 s on the 147 MB
/// image this flag was built for — and it happens before any other thread
/// exists.  Without a clock, `.streaming` holds `elapsed_s: 0` and
/// `seconds_since_last_result: 0` with a live pid for all of it, which is
/// exactly what a hung process looks like to a poller.
fn load_with_heartbeat(args: &Args, run: &StreamRun) -> Result<ConsoleProgram, String> {
    /// Stops the clock however the load ends — a panicking load would otherwise
    /// leave the thread spinning and the scope waiting on it forever.
    struct Stopper<'a>(&'a AtomicBool);
    impl Drop for Stopper<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::SeqCst);
        }
    }

    let loading = AtomicBool::new(true);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut last_status = Instant::now();
            let mut last_readme = Instant::now();
            while loading.load(Ordering::SeqCst) {
                std::thread::sleep(CLOCK_GRANULARITY);
                if !loading.load(Ordering::SeqCst) || last_status.elapsed() < TICK {
                    continue;
                }
                let readme = last_readme.elapsed() >= README_EVERY;
                run.publish_progress(readme);
                last_status = Instant::now();
                if readme {
                    last_readme = Instant::now();
                }
            }
        });
        let _stop = Stopper(&loading);
        load_program(args, DriverDefaults::Decompile)
    })
}

/// The image entry point, then `main` — the two starting points an export has
/// without a call graph, each taken only when it is one of THIS run's targets.
///
/// A headerless image has no entry in its metadata, so there the caller's own
/// `--entry`/`--addr` are the entry points it named.
fn seed_indices(prog: &ConsoleProgram, args: &Args, scheduler: &Scheduler) -> Vec<usize> {
    let entry = prog.image_metadata().and_then(|m| m.entry);
    let mut addrs: Vec<u64> = match entry {
        Some(vma) => vec![vma],
        None => args
            .entry_seeds
            .iter()
            .chain(args.addrs.iter())
            .filter_map(|selector| match selector {
                EntrySelector::Numeric(vma) if args.raw_image => prog.input_code_offset(*vma).ok(),
                EntrySelector::Numeric(vma) => Some(*vma),
                _ => None,
            })
            .collect(),
    };
    addrs = addrs
        .into_iter()
        .map(|vma| prog.find_entry_at(vma).map_or(vma, |e| e.addr.get_offset()))
        .collect();
    if let Some(named) = prog.find_entry_by_name("main") {
        addrs.push(named.addr.get_offset());
    }
    let mut seeds: Vec<usize> = Vec::new();
    for addr in addrs {
        if let Some(i) = scheduler.index_of(addr) {
            if !seeds.contains(&i) {
                seeds.push(i);
            }
        }
    }
    seeds
}

/// The writer thread: drain results as they land, and keep the whole-file
/// artifacts current on the clock even while nothing lands.
fn writer_loop(
    mut writer: ProjectWriter,
    rx: mpsc::Receiver<Vec<FuncResult>>,
    run: &StreamRun,
) -> Result<ProjectWriter, String> {
    loop {
        match rx.recv_timeout(TICK) {
            Ok(batch) => {
                for r in batch {
                    writer.append(r, run).map_err(|e| writer_died(run, e))?;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        writer.tick(run).map_err(|e| writer_died(run, e))?;
    }
    writer.finish_pending().map_err(|e| writer_died(run, e))?;
    run.publish_progress(false);
    Ok(writer)
}

/// The writer reports its own death: it is the only thread that writes
/// `.streaming`, so the status file has to say why before it stops — a poller
/// would otherwise read a frozen-but-healthy export for as long as the
/// producers took to notice.
fn writer_died(run: &StreamRun, error: String) -> String {
    run.abort.stop(Some(error.clone()));
    run.fail(&error);
    let _ = run.publish_status();
    error
}

/// `--jobs N`: the worker pool on its own thread while the main thread sweeps
/// the `.asm`.
///
/// The parent decompiles nothing here, the seeds included.  A function can take
/// the process down with it — a deep enough expression overflows the stack, and
/// a stack overflow aborts, it does not unwind — and a worker is the only place
/// where that costs one record instead of the export.
///
/// The seeds are still the scheduler's opening frontier, so they are handed out
/// first, but nothing now fills that frontier before the pool starts: until
/// their results arrive the other pullers have only the address cursor to take.
/// The `.c`'s interleaving at `--jobs N` was already completion order and
/// already not reproducible; what moved is that the seeds' neighbourhood is no
/// longer near the front of it.
#[allow(clippy::too_many_arguments)]
fn run_pooled<'scope, 'env>(
    args: &'env Args,
    layout: &'env Layout,
    prog: &ConsoleProgram,
    specs: &'env [TargetSpec],
    scheduler: &'env Scheduler,
    tx: &mpsc::Sender<Vec<FuncResult>>,
    load_seconds: f64,
    sweep: Option<&mut AsmSweep>,
    asm: &mut BufWriter<File>,
    run: &'env StreamRun,
    scope: &'scope std::thread::Scope<'scope, 'env>,
) -> Result<(Vec<String>, jobs::Retries), String> {
    let mut cfg = pool_config(
        args,
        /* want_proto= */ true,
        /* want_provenance= */ false,
        /* want_types= */ true,
        /* want_callee_hints= */ true,
        load_seconds,
    );
    cfg.discovery = crate::decompile_all::worker_discovery(prog);
    let inventory = flatten_targets(&prog.function_entries_canonical());
    let send = Mutex::new(tx.clone());
    let pool = scope.spawn(move || {
        let sink = |_indices: &[usize], produced: Vec<FuncResult>| {
            scheduler.on_results(&produced);
            if send.lock().unwrap_or_else(|e| e.into_inner()).send(produced).is_err() {
                run.abort.stop(None);
            }
        };
        jobs::run_pool_streaming(
            &cfg,
            specs,
            &inventory,
            scheduler,
            &run.workers,
            &sink,
        )
    });

    let swept = sweep.map_or(Ok(()), |sweep| sweep_to_end(prog, sweep, asm, run));
    let pooled = pool.join().map_err(|_| "the --stream worker pool panicked".to_string())?;
    swept.map_err(|e| format!("cannot write {}.asm: {e}", layout.file_name))?;
    pooled
}

/// `--jobs 1`: one thread alternating decompile batches with sweep steps, so
/// the `.c` starts after the first function and the `.asm` still completes
/// early instead of at the end of the run.
#[allow(clippy::too_many_arguments)]
fn run_serial(
    prog: &mut ConsoleProgram,
    targets: &[FunctionEntry],
    scheduler: &Scheduler,
    opts: &DecompileOptions,
    tx: &mpsc::Sender<Vec<FuncResult>>,
    mut sweep: Option<&mut AsmSweep>,
    asm: &mut BufWriter<File>,
    run: &StreamRun,
) -> Result<(), String> {
    let step = (code_bytes(prog) / SWEEP_STEPS).max(MIN_SWEEP_STEP_BYTES);
    let swept = |sweep: &Option<&mut AsmSweep>| sweep.as_deref().is_none_or(AsmSweep::is_done);
    if sweep.as_deref().is_some_and(AsmSweep::is_done) {
        run.set_asm_phase(AsmPhase::Complete);
    }
    // (kuna `elemptr`) Each body is written as it lands, so nothing can decide
    // a global or a table for the batch.
    kuna_decomp::kuna_elemptr::without_objects(prog.arch_mut());
    let mut batch = 1usize;
    loop {
        // The callee-hint context is built once per `decompile_pulled` call, so
        // the interleave is batched rather than per function, and once the sweep
        // is out of the way the rest of the run is ONE call.
        let limit = if swept(&sweep) { usize::MAX } else { batch };
        let mut taken = 0usize;
        decompile_pulled(
            prog,
            opts,
            &mut || {
                if taken >= limit || run.abort.stopped() {
                    return None;
                }
                scheduler.claim_one().map(|i| {
                    taken += 1;
                    targets[i].clone()
                })
            },
            &mut |r| {
                scheduler.on_results(std::slice::from_ref(&r));
                if tx.send(vec![r]).is_err() {
                    run.abort.stop(None);
                }
            },
        );
        if run.abort.stopped() {
            return Err(run.abort.reason());
        }
        if let Some(sweep) = sweep.as_deref_mut().filter(|sweep| !sweep.is_done()) {
            run.set_asm_phase(AsmPhase::Sweeping);
            sweep
                .step(prog, step, asm)
                .and_then(|_| asm.flush())
                .map_err(|e| format!("cannot write the disassembly: {e}"))?;
            if sweep.is_done() {
                run.set_asm_phase(AsmPhase::Complete);
            }
        }
        if taken == 0 && swept(&sweep) {
            return Ok(());
        }
        if taken > 0 {
            batch = (batch * SERIAL_BATCH_GROWTH).min(SERIAL_BATCH_MAX);
        }
    }
}

/// Finish the `.asm` sweep in one go, whatever is left of it.
fn sweep_to_end(
    prog: &ConsoleProgram,
    sweep: &mut AsmSweep,
    asm: &mut BufWriter<File>,
    run: &StreamRun,
) -> std::io::Result<()> {
    if sweep.is_done() {
        run.set_asm_phase(AsmPhase::Complete);
        return Ok(());
    }
    run.set_asm_phase(AsmPhase::Sweeping);
    while !sweep.is_done() {
        // The run is over: a finished `.asm` is no use to an export that is
        // about to report why it stopped.
        if run.abort.stopped() {
            return Ok(());
        }
        sweep.step(prog, SWEEP_STEP_BYTES, asm)?;
        asm.flush()?;
    }
    run.set_asm_phase(AsmPhase::Complete);
    Ok(())
}

fn code_bytes(prog: &ConsoleProgram) -> u64 {
    prog.sections()
        .iter()
        .filter(|(_, _, flags)| flags & section_flags::CODE != 0)
        .map(|&(_, size, _)| size)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuna_console::engine::EntryProvenance;

    fn spec(addr: u64) -> TargetSpec {
        TargetSpec {
            addr,
            space: "ram".into(),
            name: format!("sub_{addr:x}"),
            aliases: Vec::new(),
            size: 0x20,
            object_location: None,
            provenance: EntryProvenance::Mapped,
            binding: None,
            origin: None,
            import: None,
            synth: None,
        }
    }

    fn result(addr: u64, hints: Vec<u64>) -> FuncResult {
        FuncResult {
            name: format!("sub_{addr:x}"),
            address: addr,
            byte_address: addr,
            size: 0x20,
            code: Some(format!("void sub_{addr:x}(void)\n{{\n  return;\n}}\n")),
            error: None,
            proto: Some(format!("void sub_{addr:x}(void);")),
            emitted_c_name: None,
            call_declarations: Vec::new(),
            registers: Vec::new(),
            callwide_prototypes: Vec::new(),
            variables: Vec::new(),
            types: Vec::new(),
            android_calls: None,
            stack_objects: Vec::new(),
            globals: Vec::new(),
            field_calls: Vec::new(),
            line_mappings: Vec::new(),
            aliases: Vec::new(),
            object_location: None,
            callee_hints: hints,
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
    fn streamed_string_aliases_preserve_body_name_checks_in_either_order() {
        let string = |name: &str, address, size| kuna_decomp::decompile_drive::GlobalInfo {
            address, name: name.into(), declaration: format!("char {name}[{size}]"), size,
            unknown: false, direct: true, aggregate: false, elem: false, integer: false,
            read_as: Vec::new(),
            space: None,
        };
        for shadowed in [false, true] {
            for reverse in [false, true] {
                let dir = std::env::temp_dir().join(format!(
                    "kuna_stream_string_aliases_{}_{shadowed}_{reverse}", std::process::id(),
                ));
                std::fs::create_dir_all(&dir).unwrap();
                let layout = Layout {
                    binary_path: dir.join("image"), path_label: "image".into(),
                    file_name: "image".into(), out_dir: dir.clone(), selection: false, per_function: false,
                };
                let mut caller = result(0x1000, Vec::new());
                caller.globals = vec![string("whole", 0x5000, 16), string("part", 0x5004, 8)];
                caller.code = Some("void sub_1000(void) { consume(whole, part); }".into());
                let mut other = result(0x2000, Vec::new());
                if shadowed {
                    other.code = Some("void sub_2000(void) {\n  char whole[16]; // local\n  consume(whole);\n}".into());
                }
                let mut records = [caller, other];
                if reverse { records.reverse(); }
                let expected = kuna_console::project::build_header("image", "", "", &records).unwrap();
                let run = StreamRun::new(dir.clone(), ReadmeLayout::Streamed, ReadmeFacts::default(), 1);
                let mut writer = ProjectWriter::create(&layout, String::new(), BTreeSet::new()).unwrap();
                for record in records { writer.append(record, &run).unwrap(); }
                assert!(writer.records.iter().all(|r| r.code.is_none()));
                writer.write_header(Some("")).unwrap();
                let actual = std::fs::read_to_string(dir.join("image.h")).unwrap();
                assert_eq!(actual, expected);
                assert_eq!(actual.contains("#define part"), !shadowed, "{actual}");
                drop(writer);
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
    }

    #[test]
    fn conflicting_wide_contract_refuses_before_publishing_a_streamed_chunk() {
        let dir = std::env::temp_dir().join(format!("kuna_stream_callwide_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let layout = Layout {
            binary_path: dir.join("image"), path_label: "image".into(),
            file_name: "image".into(), out_dir: dir.clone(), selection: false, per_function: false,
        };
        let run = StreamRun::new(dir.clone(), ReadmeLayout::Streamed, ReadmeFacts::default(), 1);
        let mut writer = ProjectWriter::create(&layout, String::new(), BTreeSet::new()).unwrap();
        let mut first = result(0x1000, Vec::new());
        first.call_declarations = vec!["unsigned long long producer(int);".into()];
        first.callwide_prototypes = vec![kuna_decomp::kuna_callwide::ExportPrototype {
            name: "producer".into(), entry: 0x2000, signed: false,
            inputs: vec![true], definition: false,
        }];
        writer.append(first.clone(), &run).unwrap();
        let c = std::fs::read(dir.join("image.c")).unwrap();
        let index = std::fs::read(dir.join(INDEX_FILE)).unwrap();
        let mut conflicting = first;
        conflicting.callwide_prototypes[0].signed = true;
        let error = writer.append(conflicting, &run).unwrap_err();
        assert!(error.contains("incompatible contracts"), "{error}");
        assert_eq!(std::fs::read(dir.join("image.c")).unwrap(), c);
        assert_eq!(std::fs::read(dir.join(INDEX_FILE)).unwrap(), index);
        assert_eq!(writer.records.len(), 1);
        run.fail(&error);
        run.publish_status().unwrap();
        let status = std::fs::read_to_string(dir.join(STATUS_FILE)).unwrap();
        assert!(status.contains("\"phase\":\"failed\""), "{status}");
        drop(writer);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn wide_records() -> [FuncResult; 3] {
        let mut caller = result(0x1000, Vec::new());
        caller.code = Some("void sub_1000(void) { producer(1); }".into());
        caller.call_declarations = vec!["unsigned long long producer(int);".into()];
        caller.callwide_prototypes = vec![kuna_decomp::kuna_callwide::ExportPrototype {
            name: "producer".into(), entry: 0x2000, signed: false,
            inputs: vec![true], definition: false,
        }];
        let mut other = result(0x1040, Vec::new());
        other.code = Some("void sub_1040(void) { producer((unsigned int)1); }".into());
        other.call_declarations = vec!["unsigned long long producer(unsigned int);".into()];
        other.callwide_prototypes = caller.callwide_prototypes.clone();
        other.callwide_prototypes[0].inputs[0] = false;
        let mut producer = result(0x2000, Vec::new());
        producer.name = "producer".into();
        producer.code = Some("unsigned long long producer(int value) { return value; }".into());
        producer.proto = Some("unsigned long long producer(int value);".into());
        producer.callwide_prototypes = caller.callwide_prototypes.clone();
        producer.callwide_prototypes[0].definition = true;
        [caller, other, producer]
    }

    #[test]
    fn selected_producer_resolves_held_word_conflicts_without_reordering() {
        for order in [[0, 1, 2], [2, 0, 1]] {
            let dir = std::env::temp_dir().join(format!("kuna_stream_callwide_order_{}_{order:?}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let layout = Layout {
                binary_path: dir.join("image"), path_label: "image".into(),
                file_name: "image".into(), out_dir: dir.clone(), selection: false, per_function: false,
            };
            let run = StreamRun::new(dir.clone(), ReadmeLayout::Streamed, ReadmeFacts::default(), 1);
            let records = wide_records();
            let selected = records.iter().map(|r| r.byte_address).collect();
            let mut writer = ProjectWriter::create(&layout, String::new(), selected).unwrap();
            for index in order {
                let before = std::fs::read(dir.join(INDEX_FILE)).unwrap();
                writer.append(records[index].clone(), &run).unwrap();
                if order == [0, 1, 2] && index == 1 {
                    assert_eq!(writer.pending.len(), 1);
                    assert_eq!(std::fs::read(dir.join(INDEX_FILE)).unwrap(), before);
                }
            }
            writer.finish_pending().unwrap();
            assert!(writer.pending.is_empty());
            assert_eq!(writer.records.iter().map(|r| r.byte_address).collect::<Vec<_>>(),
                order.map(|index| records[index].byte_address));
            let index = std::fs::read_to_string(dir.join(INDEX_FILE)).unwrap();
            assert_eq!(index.lines().count(), 3);
            for (sequence, line) in index.lines().enumerate() {
                assert!(line.contains(&format!("\"addr\":\"0x{:x}\"", records[order[sequence]].address)), "{line}");
            }
            writer.write_header(Some("")).unwrap();
            let header = std::fs::read_to_string(dir.join("image.h")).unwrap();
            assert!(header.contains("unsigned long long producer(int value);"));
            assert!(!header.contains("extern unsigned long long producer"));
            drop(writer);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn missing_or_incompatible_selected_producer_never_publishes_held_records() {
        for change in 0..5 {
            let dir = std::env::temp_dir().join(format!("kuna_stream_callwide_missing_{}_{change}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let layout = Layout {
                binary_path: dir.join("image"), path_label: "image".into(),
                file_name: "image".into(), out_dir: dir.clone(), selection: false, per_function: false,
            };
            let run = StreamRun::new(dir.clone(), ReadmeLayout::Streamed, ReadmeFacts::default(), 1);
            let [caller, other, mut producer] = wide_records();
            let selected = [caller.byte_address, other.byte_address, producer.byte_address].into_iter().collect();
            let mut writer = ProjectWriter::create(&layout, String::new(), selected).unwrap();
            writer.append(caller, &run).unwrap();
            let c = std::fs::read(dir.join("image.c")).unwrap();
            let index = std::fs::read(dir.join(INDEX_FILE)).unwrap();
            writer.append(other, &run).unwrap();
            let error = if change == 0 {
                writer.finish_pending().unwrap_err()
            } else {
                match change {
                    1 => producer.callwide_prototypes[0].signed = true,
                    2 => producer.callwide_prototypes[0].inputs.push(true),
                    3 => producer.callwide_prototypes.clear(),
                    _ => producer.error = Some("producer failed".into()),
                }
                writer.append(producer, &run).unwrap_err()
            };
            assert_eq!(std::fs::read(dir.join("image.c")).unwrap(), c);
            assert_eq!(std::fs::read(dir.join(INDEX_FILE)).unwrap(), index);
            assert_eq!(writer.records.len(), 1);
            writer_died(&run, error);
            let status = std::fs::read_to_string(dir.join(STATUS_FILE)).unwrap();
            assert!(status.contains("\"phase\":\"failed\""), "{status}");
            drop(writer);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn actual_callers_wait_for_their_selected_producer_without_changing_c() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let image = root.join("tests/fixtures/callwide/mips32_be_declared.elf");
        let mut argv = vec![image.to_string_lossy().into_owned(), "--sleighpath".into(),
            root.join("../../..").join("specs").to_string_lossy().into_owned()];
        for (name, value) in [("bejoin", "evidence"), ("dwarf", "off"), ("narrowext", "abi"), ("callwide", "on")] {
            argv.extend(["--option".into(), name.into(), value.into()]);
        }
        for declaration in [
            "prototype consume64 unsigned long long consume64(unsigned long long value)",
            "prototype consume_two32 unsigned int consume_two32(unsigned int high,unsigned int low)",
            "prototype consume_slot unsigned long long consume_slot(unsigned int tag,unsigned long long value)",
            "prototype caller64 unsigned long long caller64(unsigned long long left,unsigned long long right)",
            "prototype caller_high32 unsigned int caller_high32(unsigned long long left,unsigned long long right)",
            "prototype caller_high16 unsigned short caller_high16(unsigned long long left,unsigned long long right)",
            "prototype caller_high8 unsigned char caller_high8(unsigned long long left,unsigned long long right)",
            "prototype caller_bool bool caller_bool(unsigned long long left,unsigned long long right)",
            "prototype caller_ignored unsigned int caller_ignored(unsigned long long left,unsigned long long right)",
        ] {
            argv.extend(["--assert".into(), declaration.into()]);
        }
        argv.push("--assert-strict".into());
        let args = crate::decompile_all::parse_args(&argv, "decompile-project").unwrap();
        let mut prog = load_program(&args, DriverDefaults::Decompile).unwrap();
        let targets: Vec<_> = ["caller64", "caller_ignored", "produce_sum"].into_iter()
            .map(|name| prog.find_entry_by_name(name).unwrap()).collect();
        let selected = targets.iter().map(|target| target.addr.get_offset()).collect();
        let records = kuna_console::project::decompile_export_targets(&mut prog, targets);
        assert_eq!(records.len(), 3);
        assert!(records.iter().all(|r| r.error.is_none() && r.code.is_some()));
        let first = records[0].callwide_prototypes.iter().find(|p| p.name == "produce_sum").unwrap();
        let second = records[1].callwide_prototypes.iter().find(|p| p.name == "produce_sum").unwrap();
        assert_eq!(first.entry, second.entry);
        assert_eq!(first.signed, second.signed);
        assert_eq!(first.inputs.len(), second.inputs.len());
        assert_ne!(first.inputs, second.inputs);
        let keep = std::env::var_os("KUNA_CALLWIDE_REPLAY_DIR");
        let dir = keep.as_ref().map_or_else(|| std::env::temp_dir()
            .join(format!("kuna_stream_actual_callwide_{}", std::process::id())), PathBuf::from);
        std::fs::create_dir_all(&dir).unwrap();
        let layout = Layout {
            binary_path: image, path_label: "callwide actual records".into(),
            file_name: "mips32_be_declared.elf".into(), out_dir: dir.clone(), selection: false, per_function: false,
        };
        let prelude = print_c_recompile_prelude(prog.arch());
        let run = StreamRun::new(dir.clone(), ReadmeLayout::Streamed, ReadmeFacts::default(), 1);
        let mut writer = ProjectWriter::create(&layout, prelude, selected).unwrap();
        let expected = render_c(&records);
        for (index, record) in records.into_iter().enumerate() {
            let before = std::fs::read(dir.join(INDEX_FILE)).unwrap();
            writer.append(record, &run).unwrap();
            if index == 1 {
                assert_eq!(writer.pending.len(), 1);
                assert_eq!(std::fs::read(dir.join(INDEX_FILE)).unwrap(), before);
            }
        }
        writer.finish_pending().unwrap();
        writer.write_header(Some(&print_c_types(prog.arch_mut()))).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("mips32_be_declared.elf.c")).unwrap(),
            format!("#include \"mips32_be_declared.elf.h\"\n\n{expected}"));
        assert_eq!(writer.records.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["caller64", "caller_ignored", "produce_sum"]);
        drop(writer);
        if keep.is_none() {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    fn specs(n: u64) -> Vec<TargetSpec> {
        (0..n).map(|i| spec(0x1000 + i * 0x20)).collect()
    }

    fn scheduler(specs: &[TargetSpec], jobs: usize, chunk: Option<usize>) -> Scheduler {
        Scheduler::new(specs, jobs, chunk, Arc::new(Abort::default()))
    }

    /// The contract the `.c`'s order rests on: seeds first, then what they
    /// reach, and only then the address-ordered remainder.
    #[test]
    fn the_scheduler_runs_the_frontier_before_the_address_cursor() {
        let specs = specs(8);
        let sched = scheduler(&specs, 1, Some(1));
        sched.seed(&[5]);
        assert_eq!(sched.claim_one(), Some(5), "a seed leads");

        // sub_10a0 (index 5) calls index 7 and index 1, in that order.
        sched.on_results(&[result(specs[5].addr, vec![specs[7].addr, specs[1].addr])]);
        assert_eq!(sched.claim_one(), Some(7));
        assert_eq!(sched.claim_one(), Some(1));
        // Frontier drained: the fallback resumes at the bottom of the address
        // order, skipping what the frontier already took.
        assert_eq!(sched.claim_one(), Some(0));
        assert_eq!(sched.claim_one(), Some(2));
    }





    /// Every target exactly once, whatever the hints claim.
    #[test]
    fn every_target_is_claimed_exactly_once() {
        let specs = specs(40);
        let sched = scheduler(&specs, 4, None);
        sched.seed(&[3, 9]);
        let mut seen: Vec<usize> = Vec::new();
        while let Some(chunk) = sched.next_chunk() {
            // Re-announce everything as a callee of everything: a hint that
            // names a claimed target must not produce a second claim.
            let hints: Vec<u64> = specs.iter().map(|s| s.addr).collect();
            for &i in &chunk {
                sched.on_results(&[result(specs[i].addr, hints.clone())]);
            }
            seen.extend(chunk);
        }
        let mut sorted = seen.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..40).collect::<Vec<_>>());
        assert_eq!(seen.len(), 40, "a target was handed out twice");
        assert!(sched.claimed_all());
        assert_eq!(seen[0], 3, "the seeds still lead");
        assert_eq!(seen[1], 9);
    }

    /// A hint to something this export did not select is scheduling noise, not
    /// a reason to decompile it — the `--addr`/`--functions` guarantee.
    #[test]
    fn a_hint_outside_the_target_set_is_ignored() {
        let specs = specs(3);
        let sched = scheduler(&specs, 1, Some(4));
        sched.on_results(&[result(specs[0].addr, vec![0xdead_beef, specs[2].addr])]);
        assert_eq!(sched.next_chunk(), Some(vec![2]));
        assert_eq!(sched.next_chunk(), Some(vec![0, 1]));
        assert_eq!(sched.next_chunk(), None);
    }

    /// `--jobs-chunk N` pins the size; otherwise it follows how much frontier
    /// there is to follow — and the address-order fallback, which is where most
    /// of a large export runs, takes full chunks whatever the frontier says.
    #[test]
    fn the_chunk_size_is_fixed_by_the_flag_and_adaptive_without_it() {
        let specs = specs(600);
        let fixed = scheduler(&specs, 4, Some(7));
        assert_eq!(fixed.next_chunk().unwrap().len(), 7);
        assert_eq!(fixed.chunk_sizes(), (7, 7), "--jobs-chunk pins both halves");

        let auto = scheduler(&specs, 4, None);
        assert_eq!(auto.chunk_sizes(), (4, CHUNK_MAX), "a thin frontier is followed closely");
        assert_eq!(
            auto.next_chunk().unwrap().len(),
            CHUNK_MAX,
            "an empty frontier IS the fallback: the cursor goes out in full chunks"
        );
        let hints: Vec<u64> = specs[100..300].iter().map(|s| s.addr).collect();
        auto.on_results(&[result(0x1, hints)]);
        assert_eq!(auto.chunk_sizes(), (CHUNK_MAX, CHUNK_MAX), "a deep frontier batches");
    }

    /// A callee with many callers is queued once: the frontier length decides
    /// the chunk size, so duplicates would make a drained frontier read as deep.
    #[test]
    fn a_repeated_hint_is_queued_once() {
        let specs = specs(8);
        let sched = scheduler(&specs, 1, Some(1));
        let callee = specs[5].addr;
        for caller in &specs[..4] {
            sched.on_results(&[result(caller.addr, vec![callee, callee])]);
        }
        assert_eq!(sched.frontier_len(), 1, "one entry per queued target");
        assert_eq!(sched.claim_one(), Some(5));
        assert_eq!(sched.frontier_len(), 0, "and it leaves when it is claimed");
        assert_eq!(sched.claim_one(), Some(0), "the cursor takes over");
    }

    /// The writer owns every artifact, so when it dies the pool must stop
    /// pulling chunks rather than decompile the rest of the binary into a
    /// closed channel.
    #[test]
    fn an_aborted_run_hands_out_no_more_work() {
        let specs = specs(40);
        let abort = Arc::new(Abort::default());
        let sched = Scheduler::new(&specs, 4, Some(4), Arc::clone(&abort));
        assert_eq!(sched.next_chunk().map(|c| c.len()), Some(4));
        abort.stop(Some("cannot replace x.h: Is a directory (os error 21)".into()));
        assert_eq!(sched.next_chunk(), None, "a stopped run schedules nothing");
        assert_eq!(sched.claim_one(), None);
        assert!(abort.reason().contains("Is a directory"), "the writer's error is the reason");
    }

    /// A producer that only saw its channel close still reports something.
    #[test]
    fn an_abort_without_a_writer_error_reports_the_sentinel() {
        let abort = Abort::default();
        abort.stop(None);
        assert!(abort.stopped());
        assert_eq!(abort.reason(), WRITER_STOPPED);
        abort.stop(Some("second".into()));
        assert_eq!(abort.reason(), "second", "the first real error wins over the sentinel");
        abort.stop(Some("third".into()));
        assert_eq!(abort.reason(), "second", "and is not overwritten by a later one");
    }

    /// Two streamed exports into one folder truncate each other's `.c` and
    /// invalidate every offset a reader took, so the second one refuses while
    /// the first is alive — and takes the folder once it is not.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_second_export_refuses_a_folder_a_live_one_is_writing() {
        let dir = std::env::temp_dir().join(format!("kuna_stream_live_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(refuse_a_live_export(&dir).is_ok(), "an empty folder is free");

        // pid 1 is alive on any Linux this runs on.
        std::fs::write(dir.join(STATUS_FILE), "{\"schema\":1,\"phase\":\"decompiling\",\"pid\":1}\n")
            .unwrap();
        let refused = refuse_a_live_export(&dir).unwrap_err();
        assert!(refused.contains("pid 1"), "{refused}");
        assert!(refused.contains("-o"), "the refusal has to say what to do instead: {refused}");
        assert!(
            refused.contains(STATUS_FILE),
            "a recycled pid is the case the folder is not really busy, so the refusal has to \
             name the file to delete: {refused}"
        );

        std::fs::write(
            dir.join(STATUS_FILE),
            format!("{{\"schema\":1,\"pid\":{}}}\n", std::process::id()),
        )
        .unwrap();
        assert!(refuse_a_live_export(&dir).is_ok(), "our own pid is not a second export");

        // Past `pid_max`, so no process can hold it: the run was killed and the
        // folder is free.
        let dead: u64 = std::fs::read_to_string("/proc/sys/kernel/pid_max")
            .map(|s| s.trim().parse::<u64>().unwrap_or(4_194_304))
            .unwrap_or(4_194_304)
            + 1;
        std::fs::write(dir.join(STATUS_FILE), format!("{{\"pid\":{dead}}}\n")).unwrap();
        assert!(refuse_a_live_export(&dir).is_ok(), "a dead pid does not hold the folder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The status file's `pid` is what a second export reads to decide whether
    /// the first is still alive.
    #[test]
    fn the_status_pid_is_readable_back_out_of_the_line() {
        let status = StreamStatus::new(2);
        let line = dumps_compact(&status.to_json());
        assert_eq!(json_number(&line, "pid"), Some(u64::from(std::process::id())));
        assert_eq!(json_number(&line, "functions_done"), Some(0));
        assert_eq!(json_number(&line, "functions_total"), None, "a null is not a number");
        assert_eq!(json_number(&line, "nope"), None);
    }

    /// Two exports into one folder must not fight over one temp path, and
    /// neither may leave one behind in a folder an agent is reading.
    #[test]
    fn an_atomic_write_names_its_temp_after_the_process() {
        let dir = std::env::temp_dir().join(format!("kuna_stream_atomic_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.h");
        let temp = temp_path(&path);
        assert_eq!(temp.parent(), path.parent(), "the temp is staged beside its target");
        let name = temp.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.ends_with(&format!(".kuna-tmp.{}", std::process::id())),
            "the temp name has to carry this process's pid, or two exports collide: {name}"
        );

        write_atomic(&path, b"one").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"one");
        assert!(leftover_temps(&dir).is_empty(), "the temp file is renamed away");
        assert!(
            write_atomic(&dir.join("nested/x.h"), b"two").is_err(),
            "a path that cannot be written is an error, not a panic"
        );

        // The rename is what fails when the target is a directory, which is the
        // one path that used to leave its staged file in the folder.
        let blocked = dir.join("y.h");
        std::fs::create_dir(&blocked).unwrap();
        assert!(write_atomic(&blocked, b"three").is_err(), "a directory cannot be replaced");
        assert!(
            leftover_temps(&dir).is_empty(),
            "a failed rename left its temp behind: {:?}",
            leftover_temps(&dir)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn leftover_temps(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().into_owned()))
            .filter(|n| n.contains("kuna-tmp"))
            .collect()
    }

    /// The status file is the run's only contract with a polling reader.
    #[test]
    fn the_status_file_carries_the_documented_schema() {
        let mut status = StreamStatus::new(4);
        let json = dumps_compact(&status.to_json());
        for field in [
            "\"schema\":1",
            "\"phase\":\"loading\"",
            "\"functions_total\":null",
            "\"functions_done\":0",
            "\"asm\":\"pending\"",
            "\"error\":null",
        ] {
            assert!(json.contains(field), "{field} missing from {json}");
        }
        status.phase = StreamPhase::Failed;
        status.total = Some(12);
        status.done = 3;
        status.failed = 1;
        status.asm = AsmPhase::Complete;
        status.error = Some("boom \"quoted\"".into());
        let json = dumps_compact(&status.to_json());
        assert!(json.contains("\"phase\":\"failed\""));
        assert!(json.contains("\"functions_total\":12"));
        assert!(json.contains("\"error\":\"boom \\\"quoted\\\"\""));
        assert_eq!(json.lines().count(), 1, "a status file is one line");
    }

    #[test]
    fn index_records_the_same_android_targets_with_and_without_a_final_span() {
        let mut row = result(0x401000, Vec::new());
        row.android_calls = Some(crate::android_calls::sample());
        for span in [IndexSpan::C(None), IndexSpan::C(Some((15, 37))), IndexSpan::File(Some("funcs/a.c"))] {
            let line: serde_json::Value = serde_json::from_str(&index_line(0, &row, span)).unwrap();
            assert_eq!(line["java_calls"][0]["targets"][0]["key"], "Ltest/Bridge;->foo(I)V");
            assert_eq!(line["binder_services"][0]["transactions"][0]["site"], "0x404014");
        }
    }

    /// An index line has to slice the `.c` to exactly its own block.
    #[test]
    fn an_index_line_slices_the_c_to_its_block() {
        let ok = result(0x401000, Vec::new());
        let block = render_c(std::slice::from_ref(&ok));
        let prelude = "#include \"x.h\"\n\n";
        let c = format!("{prelude}{block}");
        let offset = prelude.len();
        let line = index_line(0, &ok, IndexSpan::C(Some((offset as u64, block.len()))));
        assert!(line.ends_with('\n'));
        assert!(line.contains("\"seq\":0"));
        assert!(line.contains("\"addr\":\"0x401000\""));
        assert!(line.contains("\"error\":null"));
        assert!(line.contains(&format!("\"c_offset\":{offset}")));
        assert_eq!(&c[offset..offset + block.len()], block);

        let mut bad = ok;
        bad.code = None;
        bad.error = Some("budget exceeded".into());
        assert!(index_line(1, &bad, IndexSpan::C(Some((0, 0)))).contains("\"error\":\"budget exceeded\""));

        let feed = index_line(2, &bad, IndexSpan::C(None));
        assert!(feed.contains("\"c_offset\":null,\"c_len\":null"), "{feed}");
    }

    /// (issue #1971) A per-function line names the file in place of the span.
    #[test]
    fn a_per_function_index_line_names_its_file() {
        let ok = result(0x401000, Vec::new());
        let path = kuna_console::project::function_file_path(ok.address);
        assert_eq!(path, "funcs/0x400000/0x401000.c");
        let line = index_line(0, &ok, IndexSpan::File(Some(&path)));
        assert!(line.contains("\"size\":") && line.contains("\"path\":\"funcs/0x400000/0x401000.c\",\"error\":null"), "{line}");
        assert!(!line.contains("c_offset"), "{line}");
        let feed = index_line(1, &ok, IndexSpan::File(None));
        assert!(feed.contains("\"path\":null"), "{feed}");
    }
}
