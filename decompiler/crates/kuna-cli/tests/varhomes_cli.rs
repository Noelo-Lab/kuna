//! `--option varhomes primary|all`: the default names one location in each
//! local's storage comment and `all` lists every one. Nothing else in the
//! `--json` record moves, the `variables` rows of a spilled local included.
use crate::common;

use serde_json::Value;

const FIXTURE: &str = "callrettype_gcc_O0_x86_64";

fn functions(options: &[&str]) -> Vec<Value> {
    functions_of(FIXTURE, options)
}

fn functions_of(fixture: &str, options: &[&str]) -> Vec<Value> {
    let fixture = common::fixture(fixture);
    let specs = common::repo_root().join("specs").to_str().unwrap().to_owned();
    let mut args = vec!["decompile-all", fixture.as_str(), "--json", "--jobs", "1", "--sleighpath", specs.as_str()];
    args.extend_from_slice(options);
    let (stdout, stderr, code) = common::run_kuna(&args);
    assert_eq!(code, 0, "kuna {args:?}: {stderr}");
    let doc: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    doc["functions"].as_array().expect("functions").clone()
}

/// The record's `code`, as its lines without and with their trailing comment.
fn take_code(record: &mut Value) -> (Vec<String>, Vec<String>) {
    let code = record["code"].take();
    let lines: Vec<String> = code.as_str().unwrap_or("").lines().map(str::to_owned).collect();
    let bare = lines.iter().map(|line| line.split("; // ").next().unwrap_or("").to_owned()).collect();
    (bare, lines)
}

#[test]
fn varhomes_moves_only_the_storage_comments() {
    let (primary, all) = (functions(&[]), functions(&["--option", "varhomes", "all"]));
    assert_eq!(primary, functions(&["--option", "varhomes", "primary"]));
    assert_eq!(primary.len(), all.len());
    let mut listed = 0;
    for (mut one, mut every) in primary.into_iter().zip(all) {
        let ((bare, lines), (every_bare, every_lines)) = (take_code(&mut one), take_code(&mut every));
        assert_eq!(bare, every_bare);
        assert_eq!(one, every, "a field besides `code` moved");
        for (line, every_line) in lines.iter().zip(&every_lines) {
            if line == every_line {
                continue;
            }
            let (home, homes) = (line.split("; // ").nth(1).unwrap(), every_line.split("; // ").nth(1).unwrap());
            assert!(!home.contains(" | ") && homes.split(" | ").any(|place| place == home), "{line}\n{every_line}");
            listed += 1;
        }
    }
    assert!(listed > 0, "no local of {FIXTURE} passes through two locations");
}

/// `mov ecx,edi`, then as many reads of `rcx` as of `rdi`: the argument's
/// register is not where its copy lives.
#[test]
fn a_copied_argument_lives_in_the_copy() {
    let args = |value| ["--functions", "ipa_loop", "--option", "varhomes", value];
    let code = |value| functions_of("lockedcallargs_gcc_O2_x86_64", &args(value))[0]["code"].as_str().unwrap().to_owned();
    assert!(code("all").contains("  unsigned long v2; // rcx | rdi\n"), "{}", code("all"));
    assert!(code("primary").contains("  unsigned long v2; // rcx\n"), "{}", code("primary"));
}

#[test]
fn an_unknown_varhomes_value_is_refused() {
    let fixture = common::fixture(FIXTURE);
    let specs = common::repo_root().join("specs").to_str().unwrap().to_owned();
    let args = ["decompile", &fixture, "main", "--sleighpath", &specs, "--option", "varhomes", "first"];
    let (stdout, stderr, code) = common::run_kuna(&args);
    assert!(code != 0 && format!("{stdout}{stderr}").contains("primary|all"), "{code}\n{stdout}\n{stderr}");
}
