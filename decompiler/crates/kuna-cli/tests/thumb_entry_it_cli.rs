//! The Thumb IT state at a function start.

use crate::common;
use std::process::Command;

fn decompile_all(hex: &str, isa: &str, options: &[&str]) -> String {
    let bytes: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), bytes).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args(["decompile-all", image.path().to_str().unwrap(), "--raw-image", "--target", "ARM:LE:32:v7"])
        .args(["--base", "0x10000", "--entry", "0x10000", "--isa", isa, "--sleighpath"])
        .arg(common::repo_root().join("specs"))
        .args(options)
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
    let all = decompile_all(POOL, "thumb", &[]);
    assert!(all.contains("int sub_10018(int a0)\n{\n  return a0 + 3;\n}"), "{all}");
}

/// At 0x10000: `push {r4,lr}; bl 0x1000c; bl 0x10018; pop {r4,pc}`; 0x1000c
/// `push {r3,lr}; ldr r0,..; bl 0x10020; .word 0xbf1f0000`, whose last halfword
/// is an `itttt ne`; 0x10018 `push {r4,lr}; adds r0,#3; lsls r0,r0,#2; pop
/// {r4,pc}`, the four instructions it covers; 0x10020 `ldr r3,[r0]; bx r3`.
const POOL_OF_FOUR: &str = "10b500f003f800f007f810bd08b5014800f006f800001fbf10b50330800010bd03681847";

#[test]
fn an_it_word_that_covers_four_instructions_predicates_none_of_them() {
    // The first function's flow runs on through the second one's body.
    let all = decompile_all(POOL_OF_FOUR, "thumb", &["--option", "funcboundflow", "off"]);
    assert!(all.contains("int sub_10018(int a0)\n{\n  return (a0 + 3) * 4;\n}"), "{all}");
}
