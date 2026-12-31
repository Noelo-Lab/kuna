//! A read of the second return register that a callee leaves alone does not cost the call
//! its return value.

use std::path::PathBuf;
use std::process::Command;

fn decompile(command: &[&str], fixture: &str, function: &[&str]) -> String {
    let elf = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../kuna-analysis/tests/fixtures").join(fixture);
    let out = Command::new(env!("CARGO_BIN_EXE_kuna")).args(command).arg(elf).args(function).output().expect("run kuna");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

/// `use` reads what `scramble` left in EDX, across the call of `five`.
#[test]
fn a_call_keeps_the_result_its_callee_returns_in_one_register() {
    let c = decompile(&["decompile-all"], "leftover_second_return_i386.elf", &[]);
    assert!(c.contains("v1 = v2 >> 0x20;"), "{c}");
    assert!(c.contains("return five((int)v2) ^ v1;"), "{c}");
}

/// The callee leaves RDX alone, so what `mix4` reads there after the call is its own third
/// argument. The calls behind it do not take that register as an argument of theirs.
#[test]
fn a_register_the_callee_leaves_alone_keeps_the_callers_value() {
    for c in [
        decompile(&["decompile-all"], "kept_register_x86_64", &[]),
        decompile(&["decompile"], "kept_register_x86_64", &["mix4"]),
    ] {
        assert!(c.contains("v1 = mix(mix(a0,a1),a2);"), "{c}");
        assert!(c.contains("return mix(v1,a3);"), "{c}");
    }
}
