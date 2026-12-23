//! The Thumb IT state at a function start.

use crate::common;
use std::process::Command;

fn decompile_all(hex: &str, isa: &str) -> String {
    let bytes: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), bytes).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args(["decompile-all", image.path().to_str().unwrap(), "--raw-image", "--target", "ARM:LE:32:v7"])
        .args(["--base", "0x10000", "--entry", "0x10000", "--isa", isa, "--sleighpath"])
        .arg(common::repo_root().join("specs"))
        .output()
        .expect("run kuna");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// At 0x10000 (GNU as, Thumb): `push {r4,lr}; bl 0x1000c; bl 0x10018; pop
/// {r4,pc}`; 0x1000c `push {r3,lr}; ldr r0,..; bl 0x1001e; .word 0x4863bfec`,
/// whose flow runs on into the word, an `it gt` and an `ldr`; 0x10018 `push
/// {r4,lr}; adds r0,#3; pop {r4,pc}`; 0x1001e `ldr r3,[r0]; bx r3`.
const POOL: &str = "10b500f003f800f007f810bd08b5004800f005f8ecbf634810b5033010bd0368184700bf";

#[test]
fn a_pool_word_that_reads_as_it_does_not_predicate_the_next_function() {
    let all = decompile_all(POOL, "thumb");
    assert!(all.contains("int sub_10018(int a0)\n{\n  return a0 + 3;\n}"), "{all}");
}
