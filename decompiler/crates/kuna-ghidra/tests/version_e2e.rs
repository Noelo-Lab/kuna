//! `kuna_ghidra --version`: the start-up probe the Ghidra extension runs
//! before it picks between the glibc build and the static one.

use std::process::{Command, Stdio};

use kuna_ghidra::process::kuna_version;

#[test]
fn version_flag_prints_the_version_and_exits_zero() {
    let out = Command::new(env!("CARGO_BIN_EXE_kuna_ghidra"))
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .expect("spawn kuna_ghidra");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("kuna_ghidra {}\n", kuna_version())
    );
}

#[test]
fn no_argument_still_enters_the_command_loop() {
    let out = Command::new(env!("CARGO_BIN_EXE_kuna_ghidra"))
        .stdin(Stdio::null())
        .output()
        .expect("spawn kuna_ghidra");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
}
