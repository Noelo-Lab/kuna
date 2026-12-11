//! pdb end-to-end gate — THE HEADLINE: a Windows PE whose matching `.pdb` sits
//! beside it decompiles with its real function names, with no option line and no
//! environment variable (DIV-129).
//!
//! Fixtures (vendored under `kuna-analysis/tests/fixtures`):
//!   - `pdb_prog.exe` — a freestanding x86-64 PE built `clang -target
//!     x86_64-pc-windows-msvc -g -gcodeview -fuse-ld=lld`, so lld-link emitted a
//!     matching `pdb_prog.pdb` + the RSDS CodeView record naming it. Its function
//!     `pdb_demo_compute` carries NO leftover symbol kuna's loader names from (the
//!     COFF symtab is not a function-naming source), so without the `.pdb` it is a
//!     stripped `FUN_<addr>`.
//!   - `pdb_prog.pdb` — the matching `.pdb`, vendored **beside** the EXE, which is
//!     what the sidecar search finds.
//!   - `pdb_prog_mismatch.pdb` — a DIFFERENT `.pdb` (a different content-hash GUID),
//!     for the fingerprint-gate negative tests.
//! The build recipe + the pinned VMA/GUID are in `tests/fixtures/README.md`.
//!
//! ## What is proved
//!
//!  - **the shipped default, fixture dir**: `pdb_demo_compute` at `0x140001000`,
//!    found through the CodeView record's own filename resolved beside the image.
//!  - **`--option pdb off`**: the same function is an engine `FUN_*`/`sub_*`
//!    placeholder — proving the name is NOT a leftover symbol and that the PDB
//!    pass's value is what is visible.
//!  - **the EXE alone in a directory**: placeholder again — the sidecar, not the
//!    EXE, is where the name comes from.
//!  - **a stale `.pdb` beside the EXE** (the mismatch fixture copied to the
//!    sidecar name): placeholder — the GUID/age gate rejects it, which is what
//!    makes the automatic search safe to run by default.
//!  - **`kuna_pdb_path`**: an EXE with no sidecar still recovers its names from an
//!    explicitly supplied `.pdb`; and an explicit path that does NOT match falls
//!    through to a sidecar that does.
//!
//! Everything runs on the real-PE path (loading an actual PE), so the XML
//! datatest 675/158 oracles never reach this.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use kuna_base::address::Address;
use kuna_console::engine::{bootstrap_from_object, ConsoleProgram};

/// Serializes the `kuna_pdb_path` env-var dance: the pass reads the process-global
/// env at LOAD, so two tests setting it in parallel would clobber each other. Each
/// `#[test]` holds this lock for its whole body, the `verify_macho_fat` `ENV_LOCK`
/// precedent.
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// The pinned VMA of `pdb_demo_compute` in `pdb_prog.exe` (ImageBase 0x140000000 +
/// RVA 0x1000). See `tests/fixtures/README.md`.
const COMPUTE_VMA: u64 = 0x140001000;

/// The function name the PDB pass recovers (the un-mangled source name).
const COMPUTE_NAME: &str = "pdb_demo_compute";

/// The env var naming the `.pdb` to apply (the fid `kuna_fid_db` precedent).
const PDB_PATH_ENV: &str = "kuna_pdb_path";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn fixtures() -> PathBuf {
    repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures")
}

/// A scratch directory holding a copy of `pdb_prog.exe` and nothing else, so the
/// sidecar tiers find only what a test puts there.
fn isolated_exe(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kuna-verify-pdb-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create the scratch dir");
    let exe = dir.join("pdb_prog.exe");
    std::fs::copy(fixtures().join("pdb_prog.exe"), &exe).expect("copy the PE");
    exe
}

/// How to drive one run: which EXE to load, what `kuna_pdb_path` holds, and
/// whether the `pdb` option is explicitly turned off before the commit.
struct Run {
    exe: PathBuf,
    env: Option<PathBuf>,
    force_off: bool,
}

impl Run {
    /// The vendored fixture, in its own directory (the sidecar is present).
    fn fixture() -> Run {
        Run { exe: fixtures().join("pdb_prog.exe"), env: None, force_off: false }
    }
    /// A copy of the fixture alone in a scratch directory (no sidecar).
    fn isolated(tag: &str) -> Run {
        Run { exe: isolated_exe(tag), env: None, force_off: false }
    }
    fn env(mut self, pdb: PathBuf) -> Run {
        self.env = Some(pdb);
        self
    }
    fn option_off(mut self) -> Run {
        self.force_off = true;
        self
    }
    /// Place `src` beside the EXE under the sidecar name the CodeView record uses.
    fn with_sidecar(self, src: &Path) -> Run {
        let dst = self.exe.parent().expect("the EXE has a parent").join("pdb_prog.pdb");
        std::fs::copy(src, dst).expect("install the sidecar");
        self
    }
}

/// Resolve the symbol-table name at `COMPUTE_VMA` (the engine placeholder, or the
/// PDB-recovered name).
fn name_at_compute(prog: &ConsoleProgram) -> String {
    let code_space =
        prog.arch().manage().get_default_code_space().expect("a default code space").clone();
    let addr = Address::new(std::rc::Rc::clone(&code_space), COMPUTE_VMA);
    match prog.arch().symboltab.find_function_across_scopes(&addr) {
        Some((sid, _)) => prog.arch().symboltab.symbol(sid).get_name().to_string(),
        None => prog.arch().name_function(&addr),
    }
}

/// Bootstrap the run, commit the (gated) PDB facts, and return the symbol-table name at
/// `COMPUTE_VMA`.
///
/// The `.pdb` is located by the pass at LOAD (the facts are stashed during bootstrap), so
/// `kuna_pdb_path` is set BEFORE `bootstrap_from_object` and always cleared after, so runs
/// do not leak into one another. The `option` line is applied before the deferred commit,
/// matching live-CLI ordering.
fn run(r: Run) -> String {
    let root = repo_root();
    let spec_roots = vec![root.join("specs").to_str().unwrap().to_string()];
    assert!(r.exe.exists(), "missing fixture {:?}", r.exe);

    match &r.env {
        Some(p) => std::env::set_var(PDB_PATH_ENV, p),
        None => std::env::remove_var(PDB_PATH_ENV),
    }
    let prog = bootstrap_from_object(r.exe.to_str().unwrap(), "", &spec_roots);
    std::env::remove_var(PDB_PATH_ENV);

    let mut prog = prog.expect("bootstrap fixture with built processor specs");

    if r.force_off {
        prog.arch_mut().set_kuna_option("pdb", "off").expect("pdb flips off");
    }
    prog.commit_pending_analysis().expect("analysis commit succeeds");

    name_at_compute(&prog)
}

/// Is `name` an engine-generated placeholder (`FUN_*`/`sub_*`/`func_*`/`LAB_*`)?
fn is_placeholder(name: &str) -> bool {
    name.starts_with("sub_")
        || name.starts_with("func_")
        || name.starts_with("FUN_")
        || name.starts_with("LAB_")
}

/// THE HEADLINE: the shipped default names `0x140001000` from the `.pdb` sitting
/// beside the EXE — no option line, no environment variable — and `--option pdb
/// off` puts the stripped placeholder back.
#[test]
fn pdb_sidecar_names_the_function_by_default() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let on = run(Run::fixture());
    let off = run(Run::fixture().option_off());

    eprintln!("==== 0x{COMPUTE_VMA:x}  default: {on:>24}   option off: {off:>24} ====");

    assert_eq!(
        on, COMPUTE_NAME,
        "the shipped default must name 0x{COMPUTE_VMA:x} {COMPUTE_NAME} from the sidecar .pdb"
    );
    assert!(
        is_placeholder(&off),
        "`option pdb off` must leave 0x{COMPUTE_VMA:x} a generic placeholder, got `{off}`"
    );
    assert_ne!(
        off, COMPUTE_NAME,
        "`option pdb off` must NOT name the stripped function {COMPUTE_NAME} (proves it is not a leftover symbol)"
    );
}

/// The name comes from the SIDECAR, not the EXE: the same PE alone in a directory
/// keeps its placeholder, and gains the name back as soon as the `.pdb` is put
/// beside it.
#[test]
fn pdb_name_follows_the_sidecar_file() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let alone = run(Run::isolated("alone"));
    let beside = run(Run::isolated("beside").with_sidecar(&fixtures().join("pdb_prog.pdb")));

    eprintln!("==== EXE alone: {alone:>24}   EXE + .pdb: {beside:>24} ====");

    assert!(is_placeholder(&alone), "a PE with no .pdb beside it must stay stripped, got `{alone}`");
    assert_eq!(beside, COMPUTE_NAME, "dropping the matching .pdb beside the PE must name it");
}

/// THE FINGERPRINT GATE on the automatic tier: a STALE `.pdb` sitting beside the
/// EXE under the recorded name is rejected — the function stays a placeholder.
/// This is what makes the sidecar search safe to run by default.
#[test]
fn pdb_fingerprint_gate_rejects_a_stale_sidecar() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mismatch = fixtures().join("pdb_prog_mismatch.pdb");
    assert!(mismatch.exists(), "missing mismatch fixture {mismatch:?}");

    let stale = run(Run::isolated("stale").with_sidecar(&mismatch));

    eprintln!("==== stale sidecar: {stale:>24} ====");

    assert!(
        is_placeholder(&stale),
        "a guid-mismatch .pdb beside the EXE must be rejected — 0x{COMPUTE_VMA:x} must stay a placeholder, got `{stale}`"
    );
    assert_ne!(
        stale, COMPUTE_NAME,
        "the stale .pdb must NOT recover {COMPUTE_NAME} (the fingerprint gate rejected it)"
    );
}

/// A little-endian `u32` of `bytes` at `at`, as an index.
fn index_at(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

/// Where stream number `stream` of the MSF file `pdb` begins: the superblock
/// names the block size (offset 32), the directory's length (44) and the block
/// listing the directory's blocks (52); the directory is the stream count, each
/// stream's size, then each stream's blocks.
fn stream_start(pdb: &[u8], stream: usize) -> usize {
    let block = index_at(pdb, 32);
    let directory_len = index_at(pdb, 44);
    let block_map = index_at(pdb, 52) * block;
    let directory: Vec<u8> = (0..directory_len.div_ceil(block))
        .flat_map(|i| {
            let at = index_at(pdb, block_map + 4 * i) * block;
            pdb[at..at + block].iter().copied()
        })
        .collect();
    let streams = index_at(&directory, 0);
    let blocks_of = |s: usize| match index_at(&directory, 4 + 4 * s) {
        0xffff_ffff => 0,
        size => size.div_ceil(block),
    };
    let before: usize = (0..stream).map(blocks_of).sum();
    index_at(&directory, 4 + 4 * streams + 4 * before) * block
}

/// The PDB information stream and the DBI stream; each keeps its age in the third
/// `u32` of its header.
const INFORMATION_STREAM: usize = 1;
const DBI_STREAM: usize = 3;

/// A copy of `pdb_prog.pdb` (both ages 1, the EXE's record asks for 1) with the
/// age of one stream rewritten.
fn pdb_prog_with_age(tag: &str, stream: usize, age: u32) -> PathBuf {
    let mut pdb = std::fs::read(fixtures().join("pdb_prog.pdb")).expect("read the .pdb");
    let at = stream_start(&pdb, stream) + 8;
    assert_eq!(index_at(&pdb, at), 1, "the fixture's age, where the header keeps it");
    pdb[at..at + 4].copy_from_slice(&age.to_le_bytes());
    let out = std::env::temp_dir().join(format!("kuna-verify-pdb-{tag}.pdb"));
    std::fs::write(&out, pdb).expect("write the rewritten .pdb");
    out
}

/// WHICH AGE: a `.pdb` rewritten after the link — what Microsoft's symbol server
/// hands out, its publics stripped — has a raised information-stream age and the
/// link's age still in its DBI header. It is the image's `.pdb` and must name the
/// function; the same file with another link's DBI age must not.
#[test]
fn pdb_age_is_the_dbi_streams() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let rewritten = pdb_prog_with_age("rewritten", INFORMATION_STREAM, 3);
    let relinked = pdb_prog_with_age("relinked", DBI_STREAM, 2);

    let kept = run(Run::isolated("age-rewritten").with_sidecar(&rewritten));
    let refused = run(Run::isolated("age-relinked").with_sidecar(&relinked));

    eprintln!("==== information age 3: {kept:>24}   DBI age 2: {refused:>24} ====");

    assert_eq!(
        kept, COMPUTE_NAME,
        "a .pdb whose information-stream age moved on but whose DBI age is the record's must apply"
    );
    assert!(
        is_placeholder(&refused),
        "a .pdb whose DBI age is another link's must be rejected, got `{refused}`"
    );
}

/// `kuna_pdb_path` still reaches a `.pdb` that is NOT beside the image, and an
/// explicit path that fails the fingerprint gate falls through to a sidecar that
/// passes it.
#[test]
fn pdb_explicit_path_is_tried_first_and_falls_through() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let matching = fixtures().join("pdb_prog.pdb");
    let mismatch = fixtures().join("pdb_prog_mismatch.pdb");

    // No sidecar anywhere near the EXE: only the env var can supply the `.pdb`.
    let explicit = run(Run::isolated("explicit").env(matching.clone()));
    // An explicit path that does not match, with a matching sidecar present.
    let fell_through = run(Run::fixture().env(mismatch.clone()));
    // An explicit path that does not match, with nothing else to fall back to.
    let nothing_left =
        run(Run::isolated("nofallback").env(mismatch));

    eprintln!(
        "==== env only: {explicit:>24}   env mismatch + sidecar: {fell_through:>24}   env mismatch alone: {nothing_left:>24} ===="
    );

    assert_eq!(explicit, COMPUTE_NAME, "kuna_pdb_path must still reach an out-of-tree .pdb");
    assert_eq!(
        fell_through, COMPUTE_NAME,
        "a mismatching explicit path must not veto a sidecar that does match"
    );
    assert!(
        is_placeholder(&nothing_left),
        "with every candidate rejected the function stays a placeholder, got `{nothing_left}`"
    );
}

/// A C++ `.pdb` names its functions with decorated publics
/// (`??0Box@app@@QEAA@H@Z`): each demangles into its namespace, a
/// compiler-generated member reads as one identifier, and the two
/// `operator delete` overloads stay two listed functions.
#[test]
fn pdb_cpp_publics_are_demangled() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    std::env::remove_var(PDB_PATH_ENV);
    let spec_roots = vec![repo_root().join("specs").to_str().unwrap().to_string()];
    let exe = fixtures().join("pdb_cpp.exe");
    let mut prog = bootstrap_from_object(exe.to_str().unwrap(), "", &spec_roots)
        .expect("bootstrap fixture with built processor specs");
    prog.commit_pending_analysis().expect("analysis commit succeeds");

    let code_space =
        prog.arch().manage().get_default_code_space().expect("a default code space").clone();
    for (vma, name) in [
        (0x140001000, "operator new"),
        (0x140001050, "app::util::scale"),
        (0x140001080, "app::Box::Box"),
        (0x1400010b0, "app::Box::~Box"),
        (0x140001140, "app::Box::scalar_deleting_destructor"),
    ] {
        let addr = Address::new(std::rc::Rc::clone(&code_space), vma);
        assert_eq!(
            prog.arch().symboltab.function_display_name_across_scopes(&addr).as_deref(),
            Some(name),
            "the function at {vma:#x}"
        );
    }
    let deletes: Vec<u64> = prog
        .function_entries_canonical()
        .iter()
        .filter(|entry| entry.name == "operator delete")
        .map(|entry| entry.addr.get_offset())
        .collect();
    assert_eq!(deletes, [0x140001030, 0x140001040], "both overloads are listed");
}
