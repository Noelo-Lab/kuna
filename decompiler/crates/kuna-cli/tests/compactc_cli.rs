//! `--option compactc`: `comments` drops the storage comments and structuring
//! notes from the C and from the JSON `warnings`, and `on` prints a float's
//! bits as `KUNA_BITCAST`, which a `decompile-project` header defines, so the
//! export compiles as C11 and C2x exactly as it does under `off`.
//! `compactc_gcc_O2_x86_64` is built from `compactc.c` beside it.
use crate::common;
use common::process::{self, Capped};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

const FIXTURE: &str = "compactc_gcc_O2_x86_64";
const FUNCTIONS: &str = "fbits,mkf,pick,classify,rd,callp,sink,g,errp,p1,p2,done";

fn specs() -> String {
    common::repo_root().join("specs").to_str().unwrap().to_owned()
}

fn export(options: &[&str]) -> PathBuf {
    let dir = common::scratch_file(FIXTURE, "kuna");
    let mut args = vec!["decompile-project", "--functions", FUNCTIONS];
    args.extend_from_slice(options);
    let fixture = common::fixture(FIXTURE);
    let specs = specs();
    args.extend_from_slice(&[&fixture, "-o", dir.to_str().unwrap(), "--sleighpath", &specs]);
    let (_stdout, stderr, code) = common::run_kuna(&args);
    assert_eq!(code, 0, "kuna {args:?}: {stderr}");
    dir
}

fn read(dir: &PathBuf, extension: &str) -> String {
    std::fs::read_to_string(dir.join(format!("{FIXTURE}.{extension}"))).unwrap()
}

fn warning_kinds(options: &[&str]) -> Vec<String> {
    let fixture = common::fixture(FIXTURE);
    let specs = specs();
    let mut args = vec!["decompile", fixture.as_str(), "rd", "--json", "--sleighpath", specs.as_str()];
    args.extend_from_slice(options);
    let (stdout, stderr, code) = common::run_kuna(&args);
    assert_eq!(code, 0, "kuna {args:?}: {stderr}");
    let doc: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    let record = &doc["functions"][0];
    let code_text = record["code"].as_str().unwrap();
    record["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            let kind = w["kind"].as_str().unwrap().to_owned();
            assert!(code_text.contains(&format!("// {kind}")), "{kind} is not in the code:\n{code_text}");
            kind
        })
        .collect()
}

#[test]
fn compact_comments_drop_the_notes_from_the_code_and_the_warnings() {
    assert_eq!(warning_kinds(&[]), ["branch-flip", "tail-call"]);
    assert_eq!(warning_kinds(&["--option", "compactc", "comments"]), ["tail-call"]);
}

#[test]
fn a_compact_export_defines_its_bitcast_and_compiles() {
    let off = export(&[]);
    let on = export(&["--option", "compactc", "on"]);
    let (off_c, on_c) = (read(&off, "c"), read(&on, "c"));
    assert!(off_c.contains("((union { float from; unsigned int to; }){ .from = a0 }).to >> 0x17"), "{off_c}");
    assert!(off_c.contains("int v2; // eax | r12d"), "{off_c}");
    assert!(off_c.contains("// early-return x2"), "{off_c}");
    assert!(on_c.contains("return KUNA_BITCAST(float, unsigned int, a0) >> 0x17 & 0xff;"), "{on_c}");
    assert!(on_c.contains("KUNA_BITCAST(unsigned int, float, a0 & 0x7fffff | 0x3f800000)"), "{on_c}");
    assert!(!on_c.contains("union {") && !on_c.contains("// eax") && !on_c.contains("// early-return"), "{on_c}");
    assert!(on_c.contains("// tail-call") && on_c.contains("// jump-as-call"), "{on_c}");
    assert_eq!(off_c.lines().count(), on_c.lines().count());
    assert!(!read(&off, "h").contains("KUNA_BITCAST"));
    assert!(read(&on, "h").contains("#define KUNA_BITCAST(F, T, x) (((union { F from; T to; }){ .from = (x) }).to)"));
    if process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("a_compact_export_defines_its_bitcast_and_compiles: skipping the compile (no `cc`)");
        return;
    }
    for dir in [&off, &on] {
        for standard in ["-std=c11", "-std=c2x"] {
            let out = Command::new("cc")
                .args([standard, "-fsyntax-only"])
                .args(common::CC_GCC15_DEMOTE)
                .args(["-Werror=implicit-function-declaration", "-Werror=undef", "-DKUNA_DECLARE_HELPERS"])
                .arg(dir.join(format!("{FIXTURE}.c")))
                .capped_output()
                .expect("spawn cc");
            assert!(
                out.status.success(),
                "{} failed cc {standard}:\n{}",
                dir.display(),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}
