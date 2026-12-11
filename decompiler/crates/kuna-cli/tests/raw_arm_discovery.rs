//! Function entries and decode modes for interworking raw ARM32 images.

use std::path::Path;

use object::{Object, ObjectSection};
use serde_json::Value;

use crate::common;

fn functions(image: &Path, command: &str, base: &str, isa: &str, seeds: &[&str]) -> Vec<Value> {
    let args: Vec<&str> = seeds.iter().flat_map(|seed| ["--entry", *seed]).collect();
    run(image, command, base, isa, &args)
}

fn run(image: &Path, command: &str, base: &str, isa: &str, extra: &[&str]) -> Vec<Value> {
    let specs = common::repo_root().join("specs");
    let mut args = vec![
        command, image.to_str().unwrap(), "--json", "--raw-image", "--target",
        "ARM:LE:32:v7:default", "--base", base, "--isa", isa, "--sleighpath", specs.to_str().unwrap(),
    ];
    args.extend_from_slice(extra);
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

#[test]
fn thumb_callee_tail_after_an_operation_or_indirect_call_keeps_thumb() {
    // 0x8000: A32 push {r4,lr}; blx 0x8020; pop {r4,pc}.
    // 0x8020: Thumb push {r4,lr}; <op>; movs r0,#7; adds r0,#1; pop {r4,pc}.
    for op in [0x4798_u16 /* blx r3 */, 0xb672 /* cpsid i */] {
        let mut bytes = vec![0u8; 0x30];
        for (dst, word) in bytes.chunks_exact_mut(4).zip([0xe92d4010_u32, 0xfa000005, 0xe8bd8010]) {
            dst.copy_from_slice(&word.to_le_bytes());
        }
        for (dst, half) in bytes[0x20..].chunks_exact_mut(2).zip([0xb510_u16, op, 0x2007, 0x3001, 0xbd10]) {
            dst.copy_from_slice(&half.to_le_bytes());
        }
        let image = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(image.path(), bytes).unwrap();
        let rows = functions(image.path(), "decompile-all", "0x8000", "arm", &["0x8000"]);
        assert!(code(&rows, 0x8020).contains("return 8;"), "{op:#x}: {rows:?}");
    }
}

#[test]
fn a_decompiled_blx_does_not_carry_its_mode_past_the_next_entry() {
    let mut bytes = [0u8; 0x40];
    // 0x8000: Thumb push {r4,lr}; bl 0x8010; pop {r4,pc}, which nothing calls.
    bytes[..8].copy_from_slice(&[0x10, 0xb5, 0x00, 0xf0, 0x05, 0xf8, 0x10, 0xbd]);
    // 0x8010: Thumb push {r4,lr}; blx 0x8020; pop {r4,pc}, found by the sweep.
    bytes[0x10..0x18].copy_from_slice(&[0x10, 0xb5, 0x00, 0xf0, 0x06, 0xe8, 0x10, 0xbd]);
    // 0x8020: A32 add r0,r0,#1; bx lr. 0x8030: the Thumb seed, movs r0,#7; bx lr.
    for (dst, word) in bytes[0x20..0x28].chunks_exact_mut(4).zip([0xe2800001_u32, 0xe12fff1e]) {
        dst.copy_from_slice(&word.to_le_bytes());
    }
    bytes[0x30..0x34].copy_from_slice(&[0x07, 0x20, 0x70, 0x47]);
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), bytes).unwrap();

    // The seeds never reach the BLX, so only decompiling 0x8010 commits A32
    // at 0x8020; that mode must stop before the seed at 0x8030.
    let rows = functions(image.path(), "decompile-all", "0x8000", "thumb", &["0x8031"]);
    assert!(code(&rows, 0x8020).contains("return a0 + 1;"), "{rows:?}");
    assert!(code(&rows, 0x8030).contains("return 7;"), "{rows:?}");
}

#[test]
fn a32_switch_cases_reached_only_through_the_table_keep_a32() {
    let mut bytes = vec![0u8; 0x40];
    // 0x8000: the Thumb seed, push {r4,lr}; blx 0x8010; pop {r4,pc}.
    bytes[..8].copy_from_slice(&[0x10, 0xb5, 0x00, 0xf0, 0x06, 0xe8, 0x10, 0xbd]);
    // 0x8010: A32 cmp r0,#1; addls pc,pc,r0,lsl #2; b 0x8034; b 0x8024;
    // b 0x802c; then mov r0,#5 / #9 / #0, each followed by bx lr. Only the
    // computed branch reaches the table and the first two cases.
    let words = [
        0xe3500001_u32, 0x908ff100, 0xea000005, 0xea000000, 0xea000001, 0xe3a00005, 0xe12fff1e,
        0xe3a00009, 0xe12fff1e, 0xe3a00000, 0xe12fff1e,
    ];
    for (dst, word) in bytes[0x10..].chunks_exact_mut(4).zip(words) {
        dst.copy_from_slice(&word.to_le_bytes());
    }
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), bytes).unwrap();
    let rows = functions(image.path(), "decompile-all", "0x8000", "thumb", &["0x8001"]);
    let code = code(&rows, 0x8010);
    assert!(code.contains("return 5;") && code.contains("return 9;"), "{rows:?}");
}

#[test]
fn an_entry_only_an_unreached_blx_switches_is_measured_in_that_mode() {
    let mut bytes = [0u8; 0x40];
    // 0x8000: Thumb push {r4,lr}; bl 0x8010; pop {r4,pc}, which nothing calls.
    bytes[..8].copy_from_slice(&[0x10, 0xb5, 0x00, 0xf0, 0x05, 0xf8, 0x10, 0xbd]);
    // 0x8010: Thumb push {r4,lr}; blx 0x8020; pop {r4,pc}, found by the sweep.
    bytes[0x10..0x18].copy_from_slice(&[0x10, 0xb5, 0x00, 0xf0, 0x06, 0xe8, 0x10, 0xbd]);
    // 0x8020: A32 mov r4,#0x1c00000; add r0,r0,r4; bx lr, whose first
    // halfword reads as a Thumb bx lr. 0x8030: the Thumb seed.
    for (dst, word) in bytes[0x20..0x2c].chunks_exact_mut(4).zip([0xe3a04770_u32, 0xe0800004, 0xe12fff1e]) {
        dst.copy_from_slice(&word.to_le_bytes());
    }
    bytes[0x30..0x34].copy_from_slice(&[0x07, 0x20, 0x70, 0x47]);
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), bytes).unwrap();
    let rows = functions(image.path(), "functions", "0x8000", "thumb", &["0x8031"]);
    let size = |address: u64| rows.iter().find(|row| row["address"].as_u64() == Some(address)).map(|row| row["size"].clone());
    assert_eq!(size(0x8020), Some(12.into()), "{rows:?}");
    assert_eq!(size(0x8030), Some(4.into()), "{rows:?}");
}

#[test]
fn a_declared_function_between_two_opposite_mode_callees_keeps_its_mode() {
    let mut bytes = vec![0u8; 0x340];
    // 0x8000: the A32 seed, push {r4,lr}; blx 0x8100; blx 0x8300; pop {r4,pc}.
    // The Thumb leaves movs r0,#1 / #2; bx lr sit at 0x8100 and 0x8300, and a
    // declared A32 add r0,r0,#3; bx lr that nothing calls at 0x8200.
    for (dst, word) in bytes.chunks_exact_mut(4).zip([0xe92d4010_u32, 0xfa00003d, 0xfa0000bc, 0xe8bd8010]) {
        dst.copy_from_slice(&word.to_le_bytes());
    }
    bytes[0x100..0x104].copy_from_slice(&[0x01, 0x20, 0x70, 0x47]);
    for (dst, word) in bytes[0x200..0x208].chunks_exact_mut(4).zip([0xe2800003_u32, 0xe12fff1e]) {
        dst.copy_from_slice(&word.to_le_bytes());
    }
    bytes[0x300..0x304].copy_from_slice(&[0x02, 0x20, 0x70, 0x47]);
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), &bytes).unwrap();
    for declared in ["0x8200", "0x8200-0x8208"] {
        let args = ["--entry", "0x8000", "--define-function", declared];
        let rows = run(image.path(), "decompile-all", "0x8000", "arm", &args);
        assert!(code(&rows, 0x8200).contains("return a0 + 3;"), "{declared}: {rows:?}");
    }

    // The mirror image: a Thumb seed BLXes two A32 leaves around a declared
    // Thumb adds r0,#3; bx lr.
    bytes.fill(0);
    bytes[..12].copy_from_slice(&[0x10, 0xb5, 0x00, 0xf0, 0x7e, 0xe8, 0x00, 0xf0, 0x7c, 0xe9, 0x10, 0xbd]);
    for (at, value) in [(0x100, 0xe3a00001_u32), (0x300, 0xe3a00002)] {
        for (dst, word) in bytes[at..at + 8].chunks_exact_mut(4).zip([value, 0xe12fff1e]) {
            dst.copy_from_slice(&word.to_le_bytes());
        }
    }
    bytes[0x200..0x204].copy_from_slice(&[0x03, 0x30, 0x70, 0x47]);
    std::fs::write(image.path(), &bytes).unwrap();
    let args = ["--entry", "0x8001", "--define-function", "0x8201"];
    let rows = run(image.path(), "decompile-all", "0x8000", "thumb", &args);
    assert!(code(&rows, 0x8200).contains("return a0 + 3;"), "{rows:?}");
}
