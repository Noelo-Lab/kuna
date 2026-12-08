//! Generate `$OUT_DIR/language_specs.rs`: an `include_bytes!` table of the
//! repo's `.ldefs`, `.pspec` and `.cspec` files under
//! `specs/Ghidra/Processors`. registerProgram sends no language id, so
//! `src/langid.rs` names the language by finding the sent pspec and cspec
//! among these. A checkout without the tree builds an empty table.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

const EXTENSIONS: &[&str] = &["ldefs", "pspec", "cspec"];

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out);
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
        if !EXTENSIONS.contains(&ext) || !path.is_file() {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else { continue };
        let Some(parts) = rel.iter().map(|c| c.to_str()).collect::<Option<Vec<_>>>() else {
            continue;
        };
        out.push((parts.join("/"), path));
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root = manifest.join("..").join("..").join("..").join("specs").join("Ghidra").join("Processors");
    println!("cargo:rerun-if-changed={}", root.display());

    let mut files = Vec::new();
    collect(&root, &root, &mut files);
    files.sort();

    let mut src = String::from("pub static FILES: &[(&str, &[u8])] = &[\n");
    for (rel, path) in &files {
        let source = path.to_str().expect("language specs: UTF-8 path");
        writeln!(src, "    ({rel:?}, include_bytes!({source:?})),").unwrap();
    }
    src.push_str("];\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")).join("language_specs.rs");
    fs::write(out, src).expect("write language_specs.rs");
}
