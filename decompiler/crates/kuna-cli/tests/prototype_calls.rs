//! An explicit Windows x64 prototype is checked against the body it declares
//! and against how each caller fills the argument registers of a call to it.
use crate::common;

const FIXTURE: &str = "homespill_pe_x86_64.exe";
/// `sub_140001200` reads RCX, RDX, R8 and R9; `sub_140001100` sets all four for it.
const TWO: &str = "prototype sub_140001200 long long f(long long *a,long long *b)";
const FOUR: &str =
    "prototype sub_140001200 long long f(long long *a,long long *b,unsigned char *c,long long d)";
/// `sub_140001000` (the entry) sets only ECX and EDX for `sub_140001300`, after calling `sub_140001100`.
const UNUSED4: &str =
    "prototype sub_140001300 unsigned int f(unsigned int a,unsigned int b,unsigned int c,unsigned int d)";
const BODY: &str = "rejected: sub_140001200 uses incoming R8, R9 outside the asserted parameter storage";
const SETS: &str = "sub_140001100 sets R8, R9 for its call at 0x140001171, outside the asserted parameter storage";
const CROSSED: &str = "passes R8, R9 to its call at 0x140001029 from across the call at 0x14000101a, which may change them";
/// gcc -O2: `ipa_loop` sets ESI for `g2` before calling `f1`, and `ipa2` keeps
/// R9D across `f1`; `tail3` sets ESI and EDX for `t3` and jumps to it.
const IPA: &str = "lockedcallargs_gcc_O2_x86_64";

fn run(command: &str, extra: &[&str]) -> (String, String, i32) {
    run_on(FIXTURE, command, extra)
}

fn run_on(fixture: &str, command: &str, extra: &[&str]) -> (String, String, i32) {
    let image = common::fixture(fixture);
    let specs = common::repo_root().join("specs");
    let mut args = vec![command, image.as_str()];
    args.extend_from_slice(extra);
    args.extend(["--sleighpath", specs.to_str().unwrap()]);
    common::run_kuna(&args)
}

fn warnings(err: &str) -> Vec<&str> {
    err.lines().filter(|l| l.starts_with("warning: --assert")).collect()
}

#[test]
fn caller_writes_outside_the_declaration_are_reported() {
    let (_, err, code) = run("decompile-all", &["--assert", TWO]);
    assert_eq!(code, 0, "{err}");
    let lines = warnings(&err);
    assert_eq!(lines.len(), 2, "{err}");
    assert!(lines.iter().any(|l| l.ends_with(BODY)), "{err}");
    assert!(lines.iter().any(|l| l == &format!("warning: --assert {TWO:?}: {SETS}")), "{err}");
    let (_, err, code) = run("decompile-all", &["--assert", TWO, "--assert-strict"]);
    assert_eq!(code, 1, "the body's contradiction is a rejection: {err}");

    let (_, err, code) = run("decompile", &["sub_140001100", "--assert", TWO]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(warnings(&err), [format!("warning: --assert {TWO:?}: {SETS}")], "{err}");
}

#[test]
fn a_register_set_before_another_call_is_reported_and_not_fatal() {
    let (out, err, code) = run("decompile-all", &["--assert", UNUSED4, "--assert-strict", "--json"]);
    assert_eq!(code, 0, "a warning does not fail --assert-strict: {err}");
    let lines = warnings(&err);
    assert_eq!(lines.len(), 1, "{err}");
    assert!(lines[0].starts_with(&format!("warning: --assert {UNUSED4:?}: ")) && lines[0].ends_with(CROSSED), "{err}");
    let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
    let row = &doc["assertions"][0];
    assert_eq!(row["status"], "applied", "{row}");
    let listed = row["warnings"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "{row}");
    assert!(listed[0].as_str().unwrap().ends_with(CROSSED), "{row}");
}

#[test]
fn a_declaration_every_caller_fills_draws_no_warning() {
    let (out, err, code) = run("decompile-all", &["--assert", FOUR, "--json"]);
    assert_eq!(code, 0, "{err}");
    assert!(warnings(&err).is_empty(), "{err}");
    let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["assertions"][0]["warnings"], serde_json::json!([]));
}

#[test]
fn a_register_still_read_after_the_call_was_not_set_for_it() {
    let (_, err, code) = run_on(IPA, "decompile-all", &["--assert", "prototype f1 int f1(int a)"]);
    assert_eq!(code, 0, "{err}");
    assert!(warnings(&err).iter().all(|l| !l.contains(" sets ")), "{err}");
    let (_, err, code) = run_on(IPA, "decompile-all", &["--assert", "prototype t3 int t3(int a)"]);
    assert_eq!(code, 0, "{err}");
    let sets: Vec<_> = warnings(&err).into_iter().filter(|l| l.contains(" sets ")).collect();
    assert_eq!(sets.len(), 1, "{err}");
    assert!(sets[0].ends_with("tail3 sets RSI for its call at 0x4011fe, outside the asserted parameter storage"), "{err}");
}
