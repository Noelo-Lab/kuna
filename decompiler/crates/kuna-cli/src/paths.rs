//! Locate the engine programs and the compiled SLEIGH tree — the Rust port of
//! `kuna/paths.py`.
//!
//! `kuna` is the whole toolchain: its hidden `decomp_dbg` and `slacomp`
//! subcommands run the decompiler console and the SLEIGH compiler, so `kuna
//! decompile` and `kuna specs` re-enter the running binary rather than look for
//! siblings. A release build also carries the SLEIGH tree inside itself
//! ([`crate::embedded_specs`]), which makes the one file a complete install.
//!
//! A build without the embedded tree finds one in either of two layouts:
//!
//! * **a repo checkout** — `kuna` is built to
//!   `<root>/decompiler/target/[<triple>/]<profile>/kuna`, so the repo root is the
//!   directory above the `decompiler`/`target` pair and `specs/` sits under it;
//! * **an extracted directory** — a `specs/` tree beside or inside the directory
//!   holding `kuna`. There is no repo root there, so nothing may be derived from
//!   one: popping three parents off it lands on a path that exists nowhere.
//!
//! The environment overrides (`KUNA_ROOT`, `KUNA_SPECS`, `KUNA_DECOMP_DBG`,
//! `KUNA_DECOMP_TEST`, `KUNA_SLACOMP`, `KUNA_RUST_PROFILE` — all documented in
//! `docs/cli.md`) win over all of this. `decomp_test_dbg` lives outside `kuna`
//! and is still probed for under its bare and executable-suffixed names.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A non-empty environment variable read as a path (`OsString`, so a Windows
/// path that is not valid UTF-8 still resolves).
fn env_path(var: &str) -> Option<PathBuf> {
    env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The directories the running `kuna` binary lives in, best first: the one it
/// resolves to through symlinks, then the one it was started from when that
/// differs. A symlink on `PATH` to an in-tree build (`~/.local/bin/kuna ->
/// <root>/decompiler/target/release/kuna`) still finds `<root>/specs`; a release
/// archive's `specs/` placed beside the link itself is still found too.
fn exe_dirs() -> Vec<PathBuf> {
    env::current_exe().map(|exe| dirs_of(&exe)).unwrap_or_default()
}

/// [`exe_dirs`] for a given executable path (separate so a test can pin it).
fn dirs_of(exe: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let resolved = std::fs::canonicalize(exe).ok().map(|p| kuna_base::filemanage::plain_path(&p));
    for path in resolved.as_deref().into_iter().chain([exe]) {
        if let Some(dir) = path.parent().map(Path::to_path_buf) {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    dirs
}

/// The repo root when `dir` really is an in-tree build directory.
///
/// In-tree the binary sits at `<root>/decompiler/target/[<triple>/]<profile>/kuna`,
/// so the marker is a `target` directory whose parent is `decompiler`; the walk
/// covers the cross-compiled (`--target <triple>`) and `deps/` forms too.  Any
/// other directory — an extracted release archive, `/usr/local/bin` — has no repo
/// root, and this returns `None` rather than inventing one.
fn in_tree_root(dir: &Path) -> Option<PathBuf> {
    let mut cur = Some(dir);
    while let Some(d) = cur {
        let is_target = d.file_name().is_some_and(|n| n == "target");
        let parent_name = d.parent().and_then(Path::file_name);
        if is_target && parent_name.is_some_and(|n| n == "decompiler") {
            return d.parent().and_then(Path::parent).map(Path::to_path_buf);
        }
        cur = d.parent();
    }
    None
}

/// The kuna repository root (override with `KUNA_ROOT`), or the current directory
/// when the running binary is not an in-tree build.
pub fn repo_root() -> PathBuf {
    if let Some(root) = env_path("KUNA_ROOT") {
        return root;
    }
    if let Some(root) = exe_dirs().iter().find_map(|d| in_tree_root(d)) {
        return root;
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// A directory holding a SLEIGH tree (`Ghidra/Processors/...`).
fn is_spec_tree(dir: &Path) -> bool {
    dir.join("Ghidra").join("Processors").is_dir()
}

/// Where `specs_dir()` looks when neither `KUNA_SPECS` nor `KUNA_ROOT` pins it:
/// the checkout's `specs/`, then the two places a release archive's separately
/// downloaded `specs/` tree lands (inside the extracted directory, or beside it),
/// then the current directory's.
fn specs_search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push = |d: PathBuf| {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    };
    for dir in exe_dirs() {
        if let Some(root) = in_tree_root(&dir) {
            push(root.join("specs"));
        }
        push(dir.join("specs"));
        if let Some(parent) = dir.parent() {
            push(parent.join("specs"));
        }
    }
    if let Ok(cwd) = env::current_dir() {
        push(cwd.join("specs"));
    }
    if dirs.is_empty() {
        dirs.push(PathBuf::from("specs"));
    }
    dirs
}

/// The first candidate that actually holds a SLEIGH tree.
fn first_spec_tree(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().find(|d| is_spec_tree(d)).cloned()
}

/// Root passed as `-sleighpath` / `SLEIGHHOME` (contains `Ghidra/Processors/...`).
///
/// `KUNA_SPECS` and `KUNA_ROOT` pin it outright; then the tree built into this
/// binary, unpacked; otherwise the first [`specs_search_dirs`] entry that holds a
/// tree wins, falling back to the first candidate so the caller still has
/// something to name.
pub fn specs_dir() -> PathBuf {
    if let Some(specs) = env_path("KUNA_SPECS") {
        return specs;
    }
    if let Some(root) = env_path("KUNA_ROOT") {
        return root.join("specs");
    }
    if let Some(Ok(dir)) = crate::embedded_specs::tree() {
        return dir.clone();
    }
    let dirs = specs_search_dirs();
    first_spec_tree(&dirs).unwrap_or_else(|| dirs[0].clone())
}

/// The resolved SLEIGH root, or a diagnostic naming every directory probed.
pub fn require_specs_dir() -> Result<PathBuf, String> {
    let dir = specs_dir();
    if is_spec_tree(&dir) {
        return Ok(dir);
    }
    for var in ["KUNA_SPECS", "KUNA_ROOT"] {
        if env_path(var).is_some() {
            return Err(format!(
                "no SLEIGH specs at {} ({var}) -- it holds no Ghidra/Processors tree",
                dir.display()
            ));
        }
    }
    let unpack = match crate::embedded_specs::tree() {
        Some(Err(e)) => format!(" (the SLEIGH tree built into kuna could not be unpacked: {e})"),
        _ => String::new(),
    };
    Err(format!(
        "no SLEIGH specs found in {}{unpack} -- {}",
        joined(&specs_search_dirs()),
        SPECS_HINT
    ))
}

/// How to point kuna at a SLEIGH tree, for the failures that surface after the
/// directory itself resolved (a checkout that never ran `make specs`).
pub const SPECS_HINT: &str =
    "set KUNA_SPECS to a specs/ directory (from the kuna-v<ver>-specs release \
     archive), or run `make specs` in a checkout";

/// The directories [`binary`] probes, in order.
fn binary_search_dirs() -> Vec<PathBuf> {
    let exe = exe_dirs();
    let mut dirs: Vec<PathBuf> = exe.clone();
    let root = env_path("KUNA_ROOT").or_else(|| exe.iter().find_map(|d| in_tree_root(d)));
    if let Some(root) = root {
        let profile = env::var("KUNA_RUST_PROFILE").unwrap_or_else(|_| "release".to_string());
        let built = root.join("decompiler").join("target").join(profile);
        if !dirs.contains(&built) {
            dirs.push(built);
        }
    }
    dirs
}

/// The file names an engine binary can carry in `dir`: the bare name, and the
/// name plus `suffix` — `.exe` on Windows, where the release archive ships
/// `decomp_dbg.exe` and `Path::exists()` applies no suffix of its own.
fn probe_binary_with(dir: &Path, name: &str, suffix: &str) -> Option<PathBuf> {
    let bare = dir.join(name);
    if bare.is_file() {
        return Some(bare);
    }
    if suffix.is_empty() {
        return None;
    }
    let suffixed = dir.join(format!("{name}{suffix}"));
    suffixed.is_file().then_some(suffixed)
}

/// [`probe_binary_with`] against the host platform's executable suffix.
fn probe_binary(dir: &Path, name: &str) -> Option<PathBuf> {
    probe_binary_with(dir, name, env::consts::EXE_SUFFIX)
}

/// A comma-separated rendering of a probe list, for a diagnostic.
fn joined(dirs: &[PathBuf]) -> String {
    dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ")
}

/// The XML datatest corpus directory.
pub fn datatests_dir() -> PathBuf {
    repo_root().join("tests").join("datatests")
}

/// Resolve a built engine binary, honoring a per-binary env override.
///
/// An explicit `<env_var>` always wins; otherwise the binary is looked for in
/// each [`binary_search_dirs`] entry under both its bare and suffixed names.  When
/// no probe hits, the returned path is the one a checkout would build to, so the
/// caller can still test it for existence — the diagnostic to print in that case
/// is [`missing_binary`], which names what was actually probed.
pub fn binary(name: &str, env_var: &str) -> PathBuf {
    if let Some(over) = env_path(env_var) {
        return over;
    }
    let dirs = binary_search_dirs();
    for dir in &dirs {
        if let Some(found) = probe_binary(dir, name) {
            return found;
        }
    }
    match dirs.last() {
        Some(dir) => dir.join(name),
        None => PathBuf::from(name),
    }
}

/// The diagnostic for an engine binary no probe found: the directories actually
/// looked in, the override that pins one, and how to build it.
pub fn missing_binary(name: &str, env_var: &str, cargo_package: &str) -> String {
    if let Some(pinned) = env_path(env_var) {
        return format!("{name} not found at {} ({env_var})", pinned.display());
    }
    format!(
        "{name} not found in {} -- set {env_var} to point at it, or run `make binaries` \
         (or `cargo build --release -p {cargo_package}`)",
        joined(&binary_search_dirs())
    )
}

/// `env_var` itself when it is set, i.e. when it, not a probe, chose the binary.
pub fn pinned_by(env_var: &'static str) -> Option<&'static str> {
    env_path(env_var).map(|_| env_var)
}

/// A program `kuna` runs: a separate binary, or this `kuna` re-entered through
/// one of its hidden subcommands.
pub struct Program {
    pub path: PathBuf,
    pub subcommand: Option<&'static str>,
}

impl Program {
    /// A `Command` for the program, the subcommand already in its arguments.
    pub fn command(&self) -> Command {
        let mut cmd = Command::new(&self.path);
        if let Some(sub) = self.subcommand {
            cmd.arg(sub);
        }
        cmd
    }
}

/// The hidden subcommand that makes `kuna` the decompiler console.
pub const DECOMP_DBG_SUBCOMMAND: &str = "decomp_dbg";

/// The hidden subcommand that makes `kuna` the SLEIGH compiler.
pub const SLACOMP_SUBCOMMAND: &str = "slacomp";

/// `env_var`'s binary when it is set, otherwise this `kuna` running `subcommand`.
fn builtin(env_var: &str, subcommand: &'static str) -> Result<Program, String> {
    if let Some(path) = env_path(env_var) {
        if !path.exists() {
            return Err(format!(
                "{subcommand} not found at {} ({env_var})",
                path.display()
            ));
        }
        return Ok(Program { path, subcommand: None });
    }
    let path = env::current_exe().map_err(|e| format!("cannot locate the kuna binary: {e}"))?;
    Ok(Program { path, subcommand: Some(subcommand) })
}

/// The decompiler console `kuna decompile` and `kuna catalog` drive.
pub fn decomp_dbg() -> Result<Program, String> {
    builtin("KUNA_DECOMP_DBG", DECOMP_DBG_SUBCOMMAND)
}

pub fn decomp_test_dbg() -> PathBuf {
    binary("decomp_test_dbg", "KUNA_DECOMP_TEST")
}

/// The SLEIGH compiler `kuna specs` runs.
pub fn slacomp() -> Result<Program, String> {
    builtin("KUNA_SLACOMP", SLACOMP_SUBCOMMAND)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch directory, named after the calling test so parallel cases do not
    /// collide.
    fn sandbox(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("kuna_paths_{}_{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create sandbox");
        dir
    }

    /// The Windows release archive ships `decomp_dbg.exe`; the probe must find it.
    /// Pinned on every platform by passing the suffix explicitly, because
    /// `EXE_SUFFIX` is empty on the box this usually runs on.
    #[test]
    fn the_probe_finds_a_windows_named_sibling() {
        let dir = sandbox("winexe");
        std::fs::write(dir.join("decomp_dbg.exe"), b"").expect("write the shipped name");
        assert_eq!(
            probe_binary_with(&dir, "decomp_dbg", ".exe"),
            Some(dir.join("decomp_dbg.exe")),
            "the Windows archive's decomp_dbg.exe is invisible to the sibling probe"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The bare name still wins where both exist, and a suffix-less platform is
    /// unaffected by the new candidate.
    #[test]
    fn the_bare_name_is_still_preferred() {
        let dir = sandbox("bare");
        std::fs::write(dir.join("decomp_dbg"), b"").expect("write");
        std::fs::write(dir.join("decomp_dbg.exe"), b"").expect("write");
        assert_eq!(probe_binary_with(&dir, "decomp_dbg", ".exe"), Some(dir.join("decomp_dbg")));
        assert_eq!(probe_binary_with(&dir, "decomp_dbg", ""), Some(dir.join("decomp_dbg")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A directory is not a binary, and an absent one is not a hit.
    #[test]
    fn a_directory_is_not_a_binary() {
        let dir = sandbox("notafile");
        std::fs::create_dir_all(dir.join("decomp_dbg")).expect("create the decoy directory");
        assert_eq!(probe_binary_with(&dir, "decomp_dbg", ".exe"), None);
        assert_eq!(probe_binary_with(&dir, "slacomp", ".exe"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The three-parent pop is only trusted where the layout it assumes is real.
    #[test]
    fn only_an_in_tree_layout_yields_a_repo_root() {
        assert_eq!(
            in_tree_root(Path::new("/r/decompiler/target/release")),
            Some(PathBuf::from("/r"))
        );
        assert_eq!(
            in_tree_root(Path::new("/r/decompiler/target/x86_64-pc-windows-msvc/release")),
            Some(PathBuf::from("/r"))
        );
        assert_eq!(
            in_tree_root(Path::new("/r/decompiler/target/debug/deps")),
            Some(PathBuf::from("/r"))
        );
    }

    /// The extracted release archive: three parents up is `C:\`, which is why the
    /// pop must be refused rather than reported.
    #[test]
    fn an_extracted_archive_has_no_repo_root() {
        assert_eq!(in_tree_root(Path::new("/c/kuna-v1.329-windows-x86_64")), None);
        assert_eq!(in_tree_root(Path::new("/usr/local/bin")), None);
        assert_eq!(in_tree_root(Path::new("/")), None);
        // `target` alone is not the marker -- its parent must be `decompiler`.
        assert_eq!(in_tree_root(Path::new("/r/other/target/release")), None);
    }

    /// A binary started from its own directory has that directory once, also on
    /// Windows, where `canonicalize` spells it with a `\\?\` prefix.
    #[test]
    fn a_binary_that_is_no_link_has_one_directory() {
        let root = std::fs::canonicalize(sandbox("nolink")).expect("canonical sandbox");
        let root = kuna_base::filemanage::plain_path(&root);
        std::fs::write(root.join("kuna"), b"").expect("write the binary");
        assert_eq!(dirs_of(&root.join("kuna")), vec![root.clone()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A symlink on PATH to an in-tree build resolves to the build directory first,
    /// so the checkout's `specs/` is found; the link's own directory stays second.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_in_tree_binary_finds_its_checkout() {
        let root = std::fs::canonicalize(sandbox("symlink")).expect("canonical sandbox");
        let built = root.join("r").join("decompiler").join("target").join("release");
        let bin = root.join("bin");
        std::fs::create_dir_all(&built).expect("create the build dir");
        std::fs::create_dir_all(&bin).expect("create the PATH dir");
        std::fs::write(built.join("kuna"), b"").expect("write the binary");
        std::os::unix::fs::symlink(built.join("kuna"), bin.join("kuna")).expect("link it");
        let dirs = dirs_of(&bin.join("kuna"));
        assert_eq!(dirs, vec![built, bin]);
        assert_eq!(dirs.iter().find_map(|d| in_tree_root(d)), Some(root.join("r")));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The specs tree an archive user extracts beside the binaries is found.
    #[test]
    fn the_specs_probe_accepts_an_archive_layout() {
        let root = sandbox("specs");
        let bindir = root.join("kuna-v1.329-linux-x86_64");
        std::fs::create_dir_all(&bindir).expect("create the extracted binary dir");
        std::fs::create_dir_all(root.join("specs").join("Ghidra").join("Processors"))
            .expect("create the extracted specs tree");
        let candidates =
            vec![bindir.join("specs"), root.join("specs"), root.join("nowhere").join("specs")];
        assert_eq!(first_spec_tree(&candidates), Some(root.join("specs")));
        assert!(!is_spec_tree(&bindir.join("specs")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
