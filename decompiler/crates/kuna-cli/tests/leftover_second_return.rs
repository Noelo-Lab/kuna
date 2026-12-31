//! A read of the second return register that a callee leaves alone does not cost the call
//! its return value.

use std::path::PathBuf;
use std::process::Command;

#[test]
fn a_call_keeps_the_result_its_callee_returns_in_one_register() {
    let elf = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../kuna-analysis/tests/fixtures/leftover_second_return_i386.elf");
    let out = Command::new(env!("CARGO_BIN_EXE_kuna")).arg("decompile-all").arg(elf).output().expect("run kuna");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let c = String::from_utf8(out.stdout).unwrap();
    assert!(c.contains("return five(v1) ^ v2;"), "{c}");
}
