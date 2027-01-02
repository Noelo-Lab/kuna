//! `decompile-project`'s `.asm` resumes after undecodable bytes at the next
//! address an instruction can start at, on raw images of a branch over data.

use crate::common::{fixture, process::Capped, repo_root, scratch_file};

use std::path::Path;
use std::process::Command;

/// The `.asm` rows of `image` (hex) exported from `base`: `address: text`.
fn listing(language: &str, isa: &[&str], base: &str, image: &str) -> Vec<String> {
    let bytes: Vec<u8> = image
        .split_whitespace()
        .flat_map(|word| (0..word.len()).step_by(2).map(|i| u8::from_str_radix(&word[i..i + 2], 16).unwrap()))
        .collect();
    let binary = scratch_file("listing-resync", "bin");
    std::fs::write(&binary, bytes).unwrap();
    let mut args = vec!["--raw-image", "--target", language, "--base", base, "--entry", base];
    args.extend_from_slice(isa);
    let rows = exported(&binary, &args);
    std::fs::remove_file(binary).unwrap();
    rows
}

/// The `.asm` rows of `binary`, the same with and without `--stream`.
fn exported(binary: &Path, args: &[&str]) -> Vec<String> {
    let export = |stream: &[&str]| {
        let dir = scratch_file("listing-resync", "out");
        let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
            .args(["decompile-project", binary.to_str().unwrap(), "-o", dir.to_str().unwrap()])
            .args(args)
            .args(stream)
            .env("KUNA_SPECS", repo_root().join("specs"))
            .capped_output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        let asm = dir.join(format!("{}.asm", binary.file_name().unwrap().to_str().unwrap()));
        let text = std::fs::read_to_string(asm).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        text.lines()
            .take_while(|line| !line.starts_with("; --- data") && !line.starts_with("; --- variables"))
            .filter_map(|line| line.strip_prefix("  ")?.split_once(": "))
            .map(|(address, rest)| {
                let text = if rest.starts_with("db ") { rest } else { rest.get(26..).unwrap_or(rest) };
                let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                format!("{}: {text}", address.trim_start_matches('0'))
            })
            .collect::<Vec<_>>()
    };
    let rows = export(&[]);
    assert_eq!(export(&["--stream"]), rows, "{args:?}: a streamed export sweeps the same rows");
    rows
}

/// The first words of an AArch64 boot loader: `b` over a header of data.
#[test]
fn an_aarch64_listing_resumes_on_the_next_word() {
    let rows = listing(
        "AARCH64:LE:64:v8A",
        &[],
        "0x10000",
        "08000014 4c4c5f42 00001078 40e00a00 a0000d00 00000000 00000000 00000000 404238d5 1f3000f1 c0035fd6",
    );
    assert_eq!(rows[1], "10004: db 0x4c, 0x4c, 0x5f, 0x42");
    assert_eq!(rows[3], "1000c: db 0x40, 0xe0, 0x0a, 0x00, 0xa0, 0x00, 0x0d, 0x00");
    assert_eq!(rows[rows.len() - 3..], ["10020: mrs x0, currentel", "10024: cmp x0, #0xc", "10028: ret"]);
}

/// A32 and Thumb share a language that declares an alignment of two; the
/// decoding mode at the address says which one applies.
#[test]
fn an_arm_listing_resumes_on_the_grid_of_its_mode() {
    assert_eq!(
        listing("ARM:LE:32:v7", &["--isa", "arm"], "0x10000", "000000ea b8feffff 0000a0e3 1eff2fe1"),
        ["10000: b 0x10008", "10004: db 0xb8, 0xfe, 0xff, 0xff", "10008: mov r0,#0x0", "1000c: bx lr"]
    );
    assert_eq!(
        listing("ARM:LE:32:v7", &["--isa", "thumb"], "0x10000", "00e0 20b8 0120 7047"),
        ["10000: b 0x10004", "10002: db 0x20, 0xb8", "10004: movs r0,#0x1", "10006: bx lr"]
    );
}

/// Thumb code at 2 mod 4 behind A32 data, marked only by a `$t` symbol: the
/// data ends where the mode switches, also where it decodes as A32 across it.
#[test]
fn an_arm_listing_does_not_step_over_a_switch_to_thumb() {
    assert_eq!(
        exported(Path::new(&fixture("modeswitch_arm_le32")), &[]),
        [
            "10000: b 0x1000c",
            "10004: db 0xff, 0xff",
            "10006: movs r0,#0x1",
            "10008: bx lr",
            "1000a: nop",
            "1000c: b 0x10018",
            "10010: db 0xb8, 0xfe",
            "10012: ldr r0,[r1,#0x0]",
            "10014: bx lr",
            "10016: nop",
            "10018: mov r1,#0x2",
            "1001c: bx lr",
        ]
    );
}

/// The mode inferred for a stripped image switches inside the A32 `cmp`, which
/// is no proof against an instruction that decodes.
#[test]
fn an_inferred_switch_does_not_split_an_arm_instruction() {
    let rows = exported(Path::new(&fixture("modeguess_arm_le32")), &[]);
    assert_eq!(rows[5..], ["1000c: cmp r1,#0x0", "10010: movw r3,#0x26c9", "10014: bx lr"], "{rows:?}");
}

#[test]
fn a_compressed_riscv_listing_resumes_on_the_next_halfword() {
    assert_eq!(
        listing("RISCV:LE:64:default", &[], "0x10000", "11a0 0000 0545 8280"),
        ["10000: c.j 0x10004", "10002: db 0x00, 0x00", "10004: c.li a0,0x1", "10006: ret"]
    );
}

/// An AVR code address names a 16-bit word, so a refused word is one address.
#[test]
fn a_word_addressed_listing_resumes_on_the_next_word() {
    let rows = listing("avr8:LE:16:default", &[], "0x100", "01c0 ffff 81e0 0895");
    assert_eq!(rows[1..], ["101: db 0xff, 0xff", "102: ldi R24,0x1", "103: ret"]);
}

#[test]
fn an_x86_listing_resumes_on_the_next_byte() {
    assert_eq!(
        listing("x86:LE:64:default", &[], "0x10000", "eb01 06 b801000000 c3"),
        ["10000: JMP 0x10003", "10002: db 0x06", "10003: MOV EAX,0x1", "10008: RET"]
    );
}
