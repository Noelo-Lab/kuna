//! Explicit decoder selection remains independent of object header layout.

#[path = "common/arm_images.rs"]
#[allow(dead_code)]
mod arm_images;
use crate::common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn run(command: &str, binary: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kuna"))
        .arg(command)
        .arg(binary)
        .args(args)
        .args(["--mode", "fast", "--sleighpath"])
        .arg(repo_root().join("specs"))
        .output()
        .expect("run kuna")
}

fn successful(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// `add d2, d4, d4; ret` in one executable segment.
#[test]
fn a_tricore_elf_needs_no_target() {
    const BASE: u32 = 0x8000_0000;
    let code = [0x0b, 0x44, 0x00, 0x20, 0x00, 0x90];
    let mut elf = vec![0u8; 0x54];
    elf[..7].copy_from_slice(b"\x7fELF\x01\x01\x01");
    for (at, half) in [(0x10, 2u16), (0x12, 44), (0x28, 0x34), (0x2a, 0x20), (0x2c, 1)] {
        elf[at..at + 2].copy_from_slice(&half.to_le_bytes());
    }
    let size = code.len() as u32;
    for (at, word) in [(0x14, 1), (0x18, BASE), (0x1c, 0x34), (0x34, 1), (0x38, 0x54), (0x3c, BASE), (0x40, BASE)] {
        elf[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    for (at, word) in [(0x44, size), (0x48, size), (0x4c, 5u32), (0x50, 2)] {
        elf[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    elf.extend(code);
    let path = common::scratch_file("tricore-elf", "elf");
    std::fs::write(&path, &elf).unwrap();
    let found = successful(run("decompile", &path, &["0x80000000"]));
    assert!(found.contains("return a0 * 2;"), "{found}");
    let stated = successful(run("decompile", &path, &["0x80000000", "--target", "tricore:LE:32:default:default"]));
    assert_eq!(found, stated);
    // The same header of a machine without a language is still refused.
    elf[0x12] = 39;
    std::fs::write(&path, &elf).unwrap();
    assert!(!run("decompile", &path, &["0x80000000"]).status.success());
}

#[test]
fn inferred_thumb_metadata_preserves_explicit_x86_decoder() {
    let source = std::fs::read(
        repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures/armv4t_thumb_pe.exe"),
    )
    .unwrap();
    let path = common::scratch_file("pe-decoder-override", "exe");
    for machine in [0x01c2u16, 0x01c4] {
        let mut bytes = source.clone();
        let pe = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
        let section =
            pe + 24 + u16::from_le_bytes(bytes[pe + 20..pe + 22].try_into().unwrap()) as usize;
        bytes[pe + 4..pe + 6].copy_from_slice(&machine.to_le_bytes());
        bytes[pe + 40..pe + 44].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[section + 8..section + 12].copy_from_slice(&6u32.to_le_bytes());
        bytes[0x200..0x206].copy_from_slice(&[0xb8, 7, 0, 0, 0, 0xc3]);
        std::fs::write(&path, bytes).unwrap();
        for json in [false, true] {
            let mut args = vec!["0x401000", "--target", "x86:LE:32:default:gcc"];
            if json {
                args.push("--json");
            }
            let text = successful(run("decompile", &path, &args));
            assert!(text.contains("return 7;"), "{text}");
        }
        for isa in ["arm", "thumb"] {
            let output = run(
                "functions",
                &path,
                &["--target", "x86:LE:32:default:gcc", "--isa", isa],
            );
            assert!(!output.status.success());
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(
                error.contains("requires a 32-bit ARM SLEIGH target"),
                "{error}"
            );
        }
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn elf32_accepts_16_bit_x86_decoder() {
    // .code16: mov ax,7; ret, carried in an ELF32 executable.
    let mut bytes = arm_images::elf(&[0xb8, 0x07, 0x00, 0xc3], &[], &[(0, "entry", 4)]);
    bytes[18..20].copy_from_slice(&object::elf::EM_386.to_le_bytes());
    bytes[36..40].fill(0); // x86 e_flags
    let path = common::scratch_file("elf32-code16", "elf");
    std::fs::write(&path, bytes).unwrap();
    for command in ["disassemble", "read"] {
        let json = successful(run(
            command,
            &path,
            &[
                "0x10000",
                "--as",
                "code",
                "--count",
                "2",
                "--json",
                "--target",
                "x86:LE:16:Real Mode:default",
            ],
        ));
        assert!(json.contains("\"bytes\": \"b80700\""), "{json}");
        assert!(json.contains("\"size\": 3"), "{json}");
        assert!(json.contains("\"bytes\": \"c3\""), "{json}");
        assert!(json.contains("\"size\": 1"), "{json}");
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_hexagon_elf_needs_no_target() {
    // { r0 = #7 } { jumpr r31 }
    let code: Vec<u8> = [0x7800c0e0u32, 0x529fc000].into_iter().flat_map(u32::to_le_bytes).collect();
    let mut bytes = arm_images::elf(&code, &[], &[(0, "entry", 8)]);
    bytes[18..20].copy_from_slice(&object::elf::EM_HEXAGON.to_le_bytes());
    bytes[36..40].copy_from_slice(&0x60u32.to_le_bytes()); // e_flags: v60
    let path = common::scratch_file("hexagon-target", "elf");
    std::fs::write(&path, bytes).unwrap();
    let automatic = successful(run("decompile", &path, &["entry"]));
    assert!(automatic.contains("return 7;"), "{automatic}");
    let explicit = successful(run("decompile", &path, &["entry", "--target", "Hexagon:LE:32:default"]));
    assert_eq!(automatic, explicit);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_linked_xtensa_elf_needs_no_target() {
    let linked = repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures/movsp_xtensa.elf");
    let listing = successful(run("disassemble", &linked, &["0x10000", "--count", "1"]));
    assert!(listing.contains("movsp") && listing.contains("a3, a2"), "{listing}");
    let automatic = successful(run("decompile", &linked, &["0x10000"]));
    assert!(automatic.contains("return a0;"), "{automatic}");
    let explicit = successful(run("decompile", &linked, &["0x10000", "--target", "Xtensa:LE:32:default"]));
    assert_eq!(automatic, explicit);
    // Only a linked image is selected; an explicit target still opens the others.
    let mut bytes = std::fs::read(&linked).unwrap();
    let path = common::scratch_file("xtensa-target", "elf");
    for kind in [object::elf::ET_NONE, object::elf::ET_REL, object::elf::ET_CORE] {
        bytes[16..18].copy_from_slice(&kind.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        let refused = run("decompile", &path, &["0x10000"]);
        assert!(!refused.status.success(), "type {kind}");
        let error = String::from_utf8_lossy(&refused.stderr);
        assert!(error.contains("pass an explicit --target"), "type {kind}: {error}");
        let chosen = successful(run("decompile", &path, &["0x10000", "--target", "Xtensa:LE:32:default"]));
        assert!(chosen.contains("return a0;"), "type {kind}: {chosen}");
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn default_target_matches_automatic_elf_and_pe_loading() {
    let code: Vec<u8> = [0xe3a00007u32, 0xe12fff1e]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let elf = common::scratch_file("default-target", "elf");
    std::fs::write(&elf, arm_images::elf(&code, &[], &[(0, "entry", 8)])).unwrap();
    let pe = repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures/armv4t_thumb_pe.exe");
    for (path, address) in [(&elf, "0x10000"), (&pe, "0x401000")] {
        for (command, args) in [
            ("functions", vec!["--json"]),
            ("decompile", vec![address, "--json"]),
        ] {
            let automatic = successful(run(command, path, &args));
            let mut explicit = args;
            explicit.extend(["--target", "default"]);
            let default = successful(run(command, path, &explicit));
            assert_eq!(
                default, automatic,
                "{command}: default changed automatic selection"
            );
            if command == "decompile" {
                assert!(default.contains("return 7;"), "{default}");
            }
        }
    }
    std::fs::remove_file(elf).unwrap();
}

#[test]
fn fixed_a32_languages_accept_explicit_arm() {
    let code: Vec<u8> = [0xe3a00007u32, 0xe1a0f00e]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let path = common::scratch_file("fixed-a32", "elf");
    std::fs::write(&path, arm_images::elf(&code, &[], &[(0, "entry", 8)])).unwrap();
    for target in ["ARM:LE:32:v4:default", "ARM:LE:32:v5:default"] {
        for (command, args) in [
            ("decompile", vec!["entry", "--json", "--target", target]),
            (
                "disassemble",
                vec!["entry", "--count", "2", "--json", "--target", target],
            ),
        ] {
            let automatic = successful(run(command, &path, &args));
            let mut explicit = args;
            explicit.extend(["--isa", "arm"]);
            let arm = successful(run(command, &path, &explicit));
            assert_eq!(arm, automatic, "{target}: {command}");
        }
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn fixed_a32_languages_diagnose_unsupported_thumb() {
    let path = common::scratch_file("fixed-a32-thumb", "elf");
    for executable in [true, false] {
        let mut bytes = arm_images::elf(&[0x07, 0x20, 0x70, 0x47], &[], &[]);
        if !executable {
            bytes[32..36].fill(0);
            bytes[46..52].fill(0);
            let phoff = u32::from_le_bytes(bytes[28..32].try_into().unwrap()) as usize;
            bytes[phoff + 24..phoff + 28].copy_from_slice(&object::elf::PF_R.to_le_bytes());
        }
        std::fs::write(&path, bytes).unwrap();
        for target in ["ARM:LE:32:v4:default", "ARM:LE:32:v5:default"] {
            let output = run(
                "disassemble",
                &path,
                &[
                    "0x10000", "--count", "2", "--json", "--target", target, "--isa", "thumb",
                ],
            );
            assert!(!output.status.success());
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(error.contains("does not support Thumb"), "{error}");
            assert!(error.contains(target), "{error}");
            assert!(error.contains("--target"), "{error}");
            assert!(!error.contains("Non-existent context variable"), "{error}");
        }
    }
    std::fs::remove_file(path).unwrap();
}
