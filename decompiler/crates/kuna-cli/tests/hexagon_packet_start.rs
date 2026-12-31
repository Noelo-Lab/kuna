//! The search for functions in gaps starts none inside a Hexagon packet.

use std::path::PathBuf;
use std::process::Command;

/// `hidden` copies its 64-bit argument in the first instruction of its first packet. The
/// 24 functions it otherwise looks like start with the second.
#[test]
fn a_function_found_in_a_gap_starts_with_its_first_packet() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .arg("decompile-all")
        .arg(root.join("decompiler/crates/kuna-analysis/tests/fixtures/packet_start_hexagon.so"))
        .args(["--target", "Hexagon:LE:32:default", "--sleighpath"])
        .arg(root.join("specs"))
        .output()
        .expect("run kuna");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let c = String::from_utf8(out.stdout).unwrap();
    assert!(c.contains("// Function: sub_11e0 @ 0x11e0\n"), "{c}");
    assert!(!c.contains("@ 0x11e4\n"), "{c}");
}
