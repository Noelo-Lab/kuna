//! A Hexagon object file has no addresses yet: every branch and every address in it
//! waits for a relocation. Loading applies them.

use std::path::PathBuf;
use std::process::Command;

fn kuna(command: &str, file: &str, function: Option<&str>) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .arg(command)
        .arg(root.join("decompiler/crates/kuna-analysis/tests/fixtures").join(file))
        .args(function)
        .args(["--target", "Hexagon:LE:32:default", "--sleighpath"])
        .arg(root.join("specs"))
        .output()
        .expect("run kuna");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn disassemble(file: &str, function: &str) -> String {
    kuna("disassemble", file, Some(function))
}

/// The address of a function, which may be undefined here.
fn entry(file: &str, function: &str) -> String {
    let list = kuna("functions", file, None);
    let row = list.lines().find(|l| l.split('\t').nth(1) == Some(function));
    row.unwrap_or_else(|| panic!("no {function} in\n{list}")).split('\t').next().unwrap().to_string()
}

#[test]
fn a_call_in_an_object_reaches_its_function() {
    for file in ["object_hexagon.o", "object_pic_hexagon.o"] {
        let own = entry(file, "own");
        let calls = disassemble(file, "calls");
        assert_eq!(calls.matches(&format!("call {own}")).count(), 2, "{calls}");
        // A call and a tail call reach the same undefined function.
        let limit = entry(file, "limit");
        assert!(disassemble(file, "asks").contains(&format!("call {limit}")), "{limit}");
        assert!(disassemble(file, "tail").contains(&format!("jump {limit}")), "{limit}");
    }
}

#[test]
fn an_address_split_over_two_instructions_is_whole() {
    let own = disassemble("object_hexagon.o", "own");
    assert!(own.contains("memw R2,(R2<<#0x2+##0x4"), "{own}");
    let pic = disassemble("object_pic_hexagon.o", "own");
    assert!(pic.contains("add R2,PC,##0x"), "{pic}");
    assert!(!pic.contains("add R2,PC,##0x0\n"), "{pic}");
}
