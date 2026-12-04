//! (kuna) A frame local the C shows only by address on a line
//! (`waitpid(a0,&stat_loc,0)`) has that line in its `variables` row, and the
//! instruction that computes the address among the row's `addresses`.
use crate::common;

use serde_json::Value;
use std::process::Command;

fn decompile(jobs: &str) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args([
            "decompile-all",
            &common::fixture("castobject_gcc_O2_x86_64"),
            "--functions",
            "exit_code",
            "--jobs",
            jobs,
            "--json",
            "--sleighpath",
        ])
        .arg(common::repo_root().join("specs"))
        .output()
        .expect("spawn kuna");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).expect("decompile-all --json")
}

fn exit_code(doc: &Value) -> &Value {
    doc["functions"]
        .as_array()
        .expect("functions")
        .iter()
        .find(|f| f["name"] == "exit_code")
        .unwrap_or_else(|| panic!("no exit_code in {doc}"))
}

fn numbers(v: &Value) -> Vec<u64> {
    v.as_array().expect("array").iter().map(|n| n.as_u64().expect("number")).collect()
}

#[test]
fn an_address_taken_local_reports_the_line_that_passes_its_address() {
    let doc = decompile("1");
    let f = exit_code(&doc);
    let code = f["code"].as_str().expect("code");
    let call = code.lines().position(|l| l.contains("waitpid(")).expect("waitpid line") as u64 + 1;
    let row = f["variables"]
        .as_array()
        .expect("variables")
        .iter()
        .find(|v| {
            v["kind"] == "stack"
                && code.contains(&format!("&{}", v["name"].as_str().unwrap_or("?")))
        })
        .unwrap_or_else(|| panic!("no address-taken stack row in {f}"));
    let lines = numbers(&row["line_numbers"]);
    assert!(lines.contains(&call), "line {call} passes the address: {row}\n{code}");
    assert!(lines.iter().any(|&l| l > call), "the reads after the call stay: {row}");
    let addresses = numbers(&row["addresses"]);
    assert!(addresses.contains(&0x156a), "`lea 0x4(%rsp),%rsi` computes the address: {row}");
    assert!(!addresses.contains(&0x156f), "the call instruction is not the reference: {row}");
}

#[test]
fn a_worker_process_reports_the_same_reference_evidence() {
    let one = decompile("1");
    let two = decompile("2");
    assert_eq!(exit_code(&one)["variables"], exit_code(&two)["variables"]);
}
