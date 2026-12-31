//! A Hexagon function whose return is behind a conditional jump comes back to its caller.

use std::path::PathBuf;
use std::process::Command;

#[test]
fn a_call_to_a_loop_that_ends_is_followed_by_the_rest_of_its_caller() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .arg("decompile")
        .arg(root.join("decompiler/crates/kuna-analysis/tests/fixtures/conditional_jump_hexagon.elf"))
        .args(["caller", "--target", "Hexagon:LE:32:default", "--sleighpath"])
        .arg(root.join("specs"))
        .output()
        .expect("run kuna");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let c = String::from_utf8(out.stdout).unwrap();
    assert!(!c.contains("no-return"), "{c}");
    assert_eq!(c.matches("seek(").count(), 2, "{c}");
    assert!(c.contains("* 5"), "{c}");
}
