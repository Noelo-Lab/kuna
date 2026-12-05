//! Function entries and decode modes for interworking raw ARM32 images.

use std::path::Path;

use object::{Object, ObjectSection};
use serde_json::Value;

use crate::common;

fn functions(image: &Path, command: &str, base: &str, isa: &str, seeds: &[&str]) -> Vec<Value> {
    let specs = common::repo_root().join("specs");
    let mut args = vec![
        command, image.to_str().unwrap(), "--json", "--raw-image", "--target",
        "ARM:LE:32:v7:default", "--base", base, "--isa", isa, "--sleighpath", specs.to_str().unwrap(),
    ];
    for seed in seeds {
        args.extend(["--entry", *seed]);
    }
    let (stdout, stderr, status) = common::run_kuna(&args);
    assert_eq!(status, 0, "{stderr}");
    let mut output: Value = serde_json::from_str(&stdout).expect("function JSON");
    std::mem::take(output["functions"].as_array_mut().expect("function rows"))
}

fn code(rows: &[Value], address: u64) -> &str {
    let row = rows.iter().find(|row| row["address"].as_u64() == Some(address))
        .unwrap_or_else(|| panic!("missing {address:#x}: {rows:?}"));
    let code = row["code"].as_str().expect("decompiled code");
    assert!(row["error"].is_null() && !code.contains("baddata"), "{row}");
    code
}

#[test]
fn arm_bl_after_blx_keeps_arm_for_a_callee_also_seeded() {
    let elf = object::File::parse(&include_bytes!("../../kuna-analysis/tests/fixtures/arm_interwork_le32")[..]).unwrap();
    let text = elf.section_by_name(".text").unwrap();
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), text.data().unwrap()).unwrap();

    // The caller first BLXes to a Thumb leaf at +0x40, then uses ordinary BL
    // to the A32 leaf at +0x80. Treating the BLX's Thumb write as global mode
    // used to decode the later leaf as Thumb, even when it was a named seed.
    for seeds in [&["0x2000000"][..], &["0x2000000", "0x2000080"], &["0x2000080", "0x2000000"]] {
        let rows = functions(image.path(), "decompile-all", "0x2000000", "arm", seeds);
        assert!(code(&rows, 0x2000040).contains("return 7;"), "{rows:?}");
        assert!(code(&rows, 0x2000080).contains("return a0 + 1;"), "{rows:?}");
    }
}

#[test]
fn halfword_thumb_seed_cannot_supply_an_arm_call_edge() {
    // A32 BLX to 0x8012, BL to 0x801c, BX LR. Thumb 0x8012 begins
    // 0000 fb00 f000 (LSLS and MUL); its first four bytes, falsely read
    // as misaligned A32, would BLX to the same A32 leaf at 0x801c.
    let words = [
        0xfb000002_u32, 0xeb000004, 0xe12fff1e, 0, 0, 0xf000fb00, 0x00004770,
        0xe3a00007, 0xe12fff1e, 0,
    ];
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), words.into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>()).unwrap();
    let rows = functions(image.path(), "decompile-all", "0x8000", "arm", &["0x8000", "0x8012", "0x801c"]);
    assert!(code(&rows, 0x8012).contains("a0 * a0"), "{rows:?}");
    assert!(code(&rows, 0x801c).contains("return 7;"), "{rows:?}");
}

#[test]
fn nonreturning_thumb_call_cannot_paint_the_following_arm_leaf() {
    let mut bytes = [0u8; 0x34];
    // A32 push, BLX to Thumb 0x8020, pop.
    for (dst, word) in bytes.chunks_exact_mut(4).zip([0xe92d4000_u32, 0xfa000005, 0xe8bd8000]) {
        dst.copy_from_slice(&word.to_le_bytes());
    }
    // Thumb BL 0x8030, then a distinct A32 leaf at the syntactic continuation.
    bytes[0x20..0x2c].copy_from_slice(&[0x00, 0xf0, 0x06, 0xf8, 0x07, 0x00, 0xa0, 0xe3, 0x1e, 0xff, 0x2f, 0xe1]);
    bytes[0x30..0x32].copy_from_slice(&[0xfe, 0xe7]); // Thumb b .
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), bytes).unwrap();
    let rows = functions(image.path(), "decompile-all", "0x8000", "arm", &["0x8000", "0x8024"]);
    assert!(rows.iter().any(|row| row["address"].as_u64() == Some(0x8030)), "{rows:?}");
    assert!(code(&rows, 0x8024).contains("return 7;"), "{rows:?}");
}

#[test]
fn arm_blx_rewalks_a_higher_seed_in_thumb_and_follows_its_bl() {
    let mut bytes = [0u8; 0x24];
    // 0x8000: push {lr}; blx 0x8012; pop {pc}.
    bytes[..12].copy_from_slice(&[
        0x00, 0x40, 0x2d, 0xe9, 0x01, 0x00, 0x00, 0xfb, 0x00, 0x80, 0xbd, 0xe8,
    ]);
    // 0x8012: push {lr}; bl 0x8020; pop {pc}. 0x8020: movs r0,#7; bx lr.
    bytes[0x12..0x1a].copy_from_slice(&[0x00, 0xb5, 0x00, 0xf0, 0x04, 0xf8, 0x00, 0xbd]);
    bytes[0x20..].copy_from_slice(&[0x07, 0x20, 0x70, 0x47]);
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), bytes).unwrap();

    for seeds in [&["0x8000"][..], &["0x8000", "0x8012"], &["0x8012", "0x8000"]] {
        let rows = functions(image.path(), "decompile-all", "0x8000", "arm", seeds);
        assert!(code(&rows, 0x8020).contains("return 7;"), "{rows:?}");
    }
}

#[test]
fn thumb_blx_rewalks_a_lower_seed_in_arm_and_follows_its_bl() {
    let mut bytes = [0u8; 0x28];
    // 0x8000: push {lr}; bl 0x8010; add r0,r0,#1; pop {pc}.
    // 0x8010: mov r0,#7; bx lr.
    let arm = [0xe52de004, 0xeb000001, 0xe2800001, 0xe49df004, 0xe3a00007, 0xe12fff1e_u32];
    for (dst, word) in bytes.chunks_exact_mut(4).zip(arm) {
        dst.copy_from_slice(&word.to_le_bytes());
    }
    // 0x8020: push {lr}; blx 0x8000; pop {pc}.
    bytes[0x20..].copy_from_slice(&[0x00, 0xb5, 0xff, 0xf7, 0xee, 0xef, 0x00, 0xbd]);
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), bytes).unwrap();

    for seeds in [&["0x8021"][..], &["0x8021", "0x8000"], &["0x8000", "0x8021"]] {
        let rows = functions(image.path(), "decompile-all", "0x8000", "thumb", seeds);
        assert!(code(&rows, 0x8010).contains("return 7;"), "{rows:?}");
    }
}

#[test]
fn wrong_arm_hint_keeps_stateful_sweep_candidates() {
    let mut bytes = [0u8; 0x44];
    // The supplied seed is a Thumb leaf at 0x8040, but the user chose A32.
    // Only the stateful sweep sees the earlier A32 veneer `blx 0x8022`.
    bytes[..4].copy_from_slice(&0xfb000006_u32.to_le_bytes());
    // Thumb at 0x8022: push {lr}; bl 0x8030; pop {pc}.
    bytes[0x22..0x2a].copy_from_slice(&[0x00, 0xb5, 0x00, 0xf0, 0x04, 0xf8, 0x00, 0xbd]);
    bytes[0x30..0x34].copy_from_slice(&[0x07, 0x20, 0x70, 0x47]);
    bytes[0x40..].copy_from_slice(&[0x03, 0x20, 0x70, 0x47]);
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), bytes).unwrap();

    let rows = functions(image.path(), "functions", "0x8000", "arm", &["0x8041"]);
    let entries: Vec<_> = rows.iter().map(|row| row["address"].as_u64().unwrap()).collect();
    assert_eq!(entries, [0x8022, 0x8030, 0x8040]);
}
