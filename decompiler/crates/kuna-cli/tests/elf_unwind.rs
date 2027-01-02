use crate::common;
use kuna_analysis::analyzers::entry::kuna_fdeinterior::{eligible_fde_bodies, scan_fde_bodies};
use kuna_analysis::analyzers::entry::{scan_eh_frame_landing_pads, scan_eh_frame_starts};
use std::process::Command;
use crate::common::process::Capped;
#[path = "fixtures/elf_unwind_fixture.rs"]
mod fixture;

#[test]
fn bounds_follow_elf_class_and_byte_order() {
    for little in [false, true] {
        for wide in [false, true] {
            for pcrel in [false, true] {
                let bytes = fixture::image(little, wide, pcrel, false);
                let file = object::File::parse(bytes.as_slice()).unwrap();
                assert_eq!(
                    scan_eh_frame_starts(&file),
                    [0x1000],
                    "little={little} wide={wide} pcrel={pcrel}"
                );
                assert_eq!(
                    scan_fde_bodies(&file),
                    [(0x1000, 0x1024)],
                    "little={little} wide={wide} pcrel={pcrel}"
                );
                assert_eq!(eligible_fde_bodies(&file, &bytes), [(0x1000, 0x1024)]);
            }
        }
    }
}

#[test]
fn pc_read_keeps_the_complete_body_and_result() {
    for little in [false, true] {
        let path = common::scratch_file("elf-pc-read", "elf");
        std::fs::write(&path, fixture::image(little, false, true, false)).unwrap();
        let (code, err, status) = common::run_kuna(&[
            "decompile",
            path.to_str().unwrap(),
            "bump",
            "--mode",
            "fast",
        ]);
        assert_eq!(status, 0, "{code}\n{err}");
        assert!(code.contains("return a0 * 3 + 7;"), "{code}");
        assert!(
            !code.contains("sub_100c") && !code.contains("halt_baddata"),
            "{code}"
        );
        std::fs::remove_file(&path).unwrap();
        if common::process::optional_output(Command::new("cc").arg("--version")).is_none() {
            continue;
        }
        let c = common::scratch_file("elf-pc-read", "c");
        let exe = common::scratch_file("elf-pc-read", "out");
        std::fs::write(&c, format!("{code}\nint main(void) {{ for(int x=-10;x<=10;x++) if(bump(x)!=x*3+7) return 1; return 0; }}\n")).unwrap();
        common::process::required_output(
            Command::new("cc").args(["-O2", c.to_str().unwrap(), "-o", exe.to_str().unwrap()]),
        );
        assert!(Command::new(&exe).capped_status().unwrap().success());
        for file in [c, exe] {
            std::fs::remove_file(file).unwrap();
        }
    }
}

#[test]
fn pc_read_needs_an_owned_body_without_a_named_inner_entry() {
    for little in [false, true] {
        let bytes = fixture::image(little, false, true, true);
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert!(eligible_fde_bodies(&file, &bytes).is_empty());
        let path = common::scratch_file("elf-pc-read-call", "elf");
        std::fs::write(&path, bytes).unwrap();
        let args = vec!["decompile", path.to_str().unwrap(), "bump", "--mode", "fast"];
        let (code, err, status) = common::run_kuna(&args);
        assert_eq!(status, 0, "{code}\n{err}");
        assert!(code.contains("inner("), "{code}");
        assert!(!code.contains("return a0 * 3 + 7;"), "{code}");
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn stage_image_matches_authored_bytes() {
    assert_eq!(
        include_bytes!("fixtures/ppc-pc-read.elf").as_slice(),
        fixture::stage_image()
    );
    assert_eq!(
        include_bytes!("fixtures/ppc-split-read.elf").as_slice(),
        fixture::split_read_image()
    );
}

#[test]
fn landing_pad_fields_follow_elf_class_and_byte_order() {
    for little in [false, true] {
        for wide in [false, true] {
            for pcrel in [false, true] {
                let bytes = fixture::lsda_image(little, wide, pcrel);
                let file = object::File::parse(bytes.as_slice()).unwrap();
                assert_eq!(scan_eh_frame_starts(&file), [0x1000]);
                assert_eq!(
                    scan_eh_frame_landing_pads(&file),
                    [0x100c],
                    "little={little} wide={wide} pcrel={pcrel}"
                );
            }
        }
    }
}

#[test]
fn fde_only_entries_keep_their_emitted_body() {
    for little in [false, true] {
        let mut bytes = fixture::image(little, false, true, false);
        let word = |v: u32| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let shoff = if little {
            u32::from_le_bytes(bytes[32..36].try_into().unwrap())
        } else {
            u32::from_be_bytes(bytes[32..36].try_into().unwrap())
        } as usize;
        bytes[24..28].copy_from_slice(&word(0));
        bytes[shoff + 3 * 40 + 4..shoff + 3 * 40 + 8].copy_from_slice(&word(1));
        let path = common::scratch_file("elf-fde-only", "elf");
        std::fs::write(&path, bytes).unwrap();
        let (out, err, status) = common::run_kuna(&[
            "decompile-all",
            path.to_str().unwrap(),
            "--json",
            "--mode",
            "fast",
        ]);
        assert_eq!(status, 0, "{out}\n{err}");
        let data: serde_json::Value = serde_json::from_str(&out).unwrap();
        let functions = data["functions"].as_array().unwrap();
        assert!(
            functions.iter().any(|f| f["address"] == 0x1000u64
                && f["code"]
                    .as_str()
                    .is_some_and(|c| c.contains("return a0 * 3 + 7;"))),
            "{out}"
        );
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn shared_unwind_does_not_suppress_unnamed_pic_stubs_in_text() {
    use object::{Object, ObjectSection};
    for little in [false, true] {
        for code in [
            [0x817e0000u32, 0x7d6903a6, 0x4e800420, 0x60000000],
            [0x3d7e0000u32, 0x816b0000, 0x7d6903a6, 0x4e800420],
        ] {
            let mut bytes = fixture::image(little, false, true, false);
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let offset = file
                .section_by_name(".text")
                .unwrap()
                .file_range()
                .unwrap()
                .0 as usize;
            for i in 0..8 {
                let word = if little {
                    code[i % 4].to_le_bytes()
                } else {
                    code[i % 4].to_be_bytes()
                };
                bytes[offset + i * 4..offset + i * 4 + 4].copy_from_slice(&word);
            }
            let file = object::File::parse(bytes.as_slice()).unwrap();
            assert_eq!(scan_fde_bodies(&file), [(0x1000, 0x1024)]);
            assert!(eligible_fde_bodies(&file, &bytes).is_empty());
            for i in 0..8 {
                let nop = if little {
                    0x60000000u32.to_le_bytes()
                } else {
                    0x60000000u32.to_be_bytes()
                };
                bytes[offset + i * 4..offset + i * 4 + 4].copy_from_slice(&nop);
            }
            let file = object::File::parse(bytes.as_slice()).unwrap();
            assert_eq!(eligible_fde_bodies(&file, &bytes), [(0x1000, 0x1024)]);
        }
    }
}

fn with_text(little: bool, code: &[u32]) -> Vec<u8> {
    use object::{Object, ObjectSection};
    let mut bytes = fixture::image(little, false, true, false);
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let offset = file.section_by_name(".text").unwrap().file_range().unwrap().0 as usize;
    for (i, &w) in code.iter().enumerate() {
        let word = if little { w.to_le_bytes() } else { w.to_be_bytes() };
        bytes[offset + i * 4..offset + i * 4 + 4].copy_from_slice(&word);
    }
    bytes
}

/// A shared linker FDE begins with a stub; an ordinary function whose tail is
/// stub-shaped begins with its own prologue and keeps its FDE. Absolute stubs
/// mark a shared FDE as well as r30-relative ones.
#[test]
fn only_an_fde_that_starts_with_a_stub_is_a_shared_stub_range() {
    let nop = 0x6000_0000;
    let short = [0x817e_0000, 0x7d69_03a6, 0x4e80_0420, nop];
    let absolute = [0x3d60_0000, 0x816b_3000, 0x7d69_03a6, 0x4e80_0420];
    let prologue = [0x7c08_02a6, nop, nop, nop, nop];
    for little in [false, true] {
        for (code, shared) in [
            ([absolute, absolute].concat(), true),
            ([&prologue[..], &short[..]].concat(), false),
            ([&prologue[..], &absolute[..]].concat(), false),
        ] {
            let bytes = with_text(little, &code);
            let file = object::File::parse(bytes.as_slice()).unwrap();
            assert_eq!(scan_fde_bodies(&file), [(0x1000, 0x1024)]);
            assert_eq!(
                eligible_fde_bodies(&file, &bytes).is_empty(),
                shared,
                "little={little} code={code:x?}"
            );
        }
    }
}

/// A forward `bcl 20,31` to a helper that returns through LR is a local call,
/// not a PC read: the code after the call stays in the caller.
#[test]
fn bcl_to_a_returning_helper_remains_a_call() {
    for little in [false, true] {
        let code = [
            0x7c08_02a6, // mflr r0
            0x429f_0011, // bcl 20,31,0x1014
            0x3863_0001, // addi r3,r3,1
            0x7c08_03a6, // mtlr r0
            0x4e80_0020, // blr
            0x1c63_0003, // mulli r3,r3,3
            0x3863_0007, // addi r3,r3,7
            0x4e80_0020, // blr
            0x6000_0000,
        ];
        let path = common::scratch_file("elf-bcl-helper", "elf");
        std::fs::write(&path, with_text(little, &code)).unwrap();
        let (out, err, status) = common::run_kuna(&["decompile", path.to_str().unwrap(), "bump", "--mode", "fast"]);
        std::fs::remove_file(path).unwrap();
        assert_eq!(status, 0, "{out}\n{err}");
        assert!(out.contains("+ 1") && out.contains("1014"), "little={little}: {out}");
        assert!(!out.contains("return a0 * 3 + 7;"), "little={little}: {out}");
    }
}

/// A helper that reads LR but never loads a skipped word through that register is
/// a call, whether it returns through LR, restores LR first, tail-jumps away or
/// overwrites the register before loading through it.
#[test]
fn bcl_to_a_helper_without_a_literal_load_remains_a_call() {
    let helpers: [&[u32]; 5] = [
        &[0x7c88_02a6, 0x4e80_0020], // mflr r4; blr
        &[0x7c88_02a6, 0x7c88_03a6, 0x4e80_0020], // mflr r4; mtlr r4; blr
        &[
            0x7c08_02a6, // mflr r0
            0x9421_fff0, // stwu r1,-16(r1)
            0x9001_0014, // stw r0,20(r1)
            0x3860_0007, // li r3,7
            0x8001_0014, // lwz r0,20(r1)
            0x7c08_03a6, // mtlr r0
            0x3821_0010, // addi r1,r1,16
            0x4e80_0020, // blr
        ],
        &[0x7c88_02a6, 0x4800_0000], // mflr r4; b .
        &[0x7d28_02a6, 0x3920_0000, 0x8129_0000, 0x4e80_0020], // mflr r9; li r9,0; lwz r9,0(r9); blr
    ];
    for helper in helpers {
        let tail = 0x10 + 4 * helper.len() as u32;
        let code = [
            &[
                0x7c08_02a6, // mflr r0
                0x429f_000d, // bcl 20,31,0x1010
                0x3863_0001, // addi r3,r3,1
                0x4800_0000 | tail - 0x0c,
            ][..],
            helper,
            &[0x7c08_03a6, 0x4e80_0020], // mtlr r0; blr
        ]
        .concat();
        for little in [false, true] {
            let path = common::scratch_file("elf-bcl-lr-helper", "elf");
            std::fs::write(&path, fixture::image_with_code(little, &code)).unwrap();
            let (out, err, status) = common::run_kuna(&["decompile", path.to_str().unwrap(), "bump", "--mode", "fast"]);
            std::fs::remove_file(path).unwrap();
            assert_eq!(status, 0, "{out}\n{err}");
            assert!(out.contains("sub_1010(") && out.contains("+ 1"), "little={little} helper={helper:x?}: {out}");
        }
    }
}

/// A helper that loads a skipped word but then resumes at the skipped words, by
/// moving the register back into LR or returning before restoring LR, is a call;
/// a D-form load based on r0 is absolute, not through r0.
#[test]
fn bcl_to_a_helper_that_returns_into_the_skipped_words_remains_a_call() {
    let helpers: [&[u32]; 4] = [
        &[0x7c88_02a6, 0x80a4_0000, 0x7c88_03a6, 0x4e80_0020], // mflr r4; lwz r5,0(r4); mtlr r4; blr
        &[0x7c88_02a6, 0x80a4_0000, 0x4e80_0020], // mflr r4; lwz r5,0(r4); blr
        &[0x7c88_02a6, 0x80a4_0000, 0x3884_0004, 0x7c88_03a6, 0x4e80_0020], // ...; addi r4,r4,4; mtlr r4; blr
        &[0x7c08_02a6, 0x80a0_0000, 0x4e80_0020], // mflr r0; lwz r5,0(0); blr
    ];
    for helper in helpers {
        let tail = 0x10 + 4 * helper.len() as u32;
        let code = [
            &[
                0x7c08_02a6, // mflr r0
                0x429f_000d, // bcl 20,31,0x1010
                0x3863_0001, // addi r3,r3,1
                0x4800_0000 | tail - 0x0c,
            ][..],
            helper,
            &[0x7c08_03a6, 0x4e80_0020], // mtlr r0; blr
        ]
        .concat();
        for little in [false, true] {
            let path = common::scratch_file("elf-bcl-lr-resume", "elf");
            std::fs::write(&path, fixture::image_with_code(little, &code)).unwrap();
            let (out, err, status) = common::run_kuna(&["decompile", path.to_str().unwrap(), "bump", "--mode", "fast"]);
            std::fs::remove_file(path).unwrap();
            assert_eq!(status, 0, "{out}\n{err}");
            assert!(out.contains("sub_1010(") && out.contains("+ 1"), "little={little} helper={helper:x?}: {out}");
        }
    }
}

/// The literal load may be scheduled after unrelated instructions.
#[test]
fn pc_read_literal_load_may_follow_other_instructions() {
    for (first, second, captures_pc) in [
        (0x7d49_03a6, 0x7d49_02a6, true), // mtctr r10; mfctr r10
        (0x3940_fff8, 0x7d1f_546e, true), // li r10,-8; lfsux f8,r31,r10
        (0x3940_fff8, 0x7d3f_546e, true), // li r10,-8; lfsux f9,r31,r10
        (0x3940_fff8, 0x7d1f_54ee, true), // li r10,-8; lfdux f8,r31,r10
        (0x3940_fff8, 0x7d3f_54ee, true), // li r10,-8; lfdux f9,r31,r10
        (0x3940_fff8, 0x7d09_546e, false), // li r10,-8; lfsux f8,r9,r10
        (0x3940_fff8, 0x7d09_54ee, false), // li r10,-8; lfdux f8,r9,r10
        // Reserved encodings with bit 0 set or RA zero keep the conservative check.
        (0x3940_fff8, 0x7d3f_546f, false),
        (0x3940_fff8, 0x7d3f_54ef, false),
        (0x3940_fff8, 0x7d20_546e, false),
        (0x3940_fff8, 0x7d20_54ee, false),
    ] {
        let code = fixture::scheduled_code(first, second);
        for little in [false, true] {
            let path = common::scratch_file("elf-pc-read-scheduled", "elf");
            std::fs::write(&path, fixture::image_with_code(little, &code)).unwrap();
            let (out, err, status) = common::run_kuna(&["decompile", path.to_str().unwrap(), "bump", "--mode", "fast"]);
            std::fs::remove_file(path).unwrap();
            assert_eq!(status, 0, "{out}\n{err}");
            let call = out.contains("sub_100c(");
            let result = out.contains("return a0 * 3 + 7;");
            if captures_pc {
                assert!(result && !call && !out.contains("halt_baddata"), "little={little} op={second:x}: {out}");
            } else {
                assert!(call && !result, "little={little} op={second:x}: {out}");
            }
        }
    }
}

/// GCC may branch from several PC reads to one block that reads LR; the read
/// still counts when it is reached by a direct branch inside the body.
#[test]
fn pc_read_through_a_branch_to_a_shared_lr_read() {
    let code = [
        0x7c08_02a6, // mflr r0
        0x429f_0009, // bcl 20,31,0x100c
        7,
        0x4800_0008, // b 0x1014
        0x7fe0_0008, // trap
        0x7d28_02a6, // mflr r9
        0x8129_0000, // lwz r9,0(r9)
        0x1c63_0003, // mulli r3,r3,3
        0x7c63_4a14, // add r3,r3,r9
        0x7c08_03a6, // mtlr r0
        0x4e80_0020, // blr
    ];
    for little in [false, true] {
        let path = common::scratch_file("elf-pc-read-branch", "elf");
        std::fs::write(&path, fixture::image_with_code(little, &code)).unwrap();
        let (out, err, status) = common::run_kuna(&["decompile", path.to_str().unwrap(), "bump", "--mode", "fast"]);
        std::fs::remove_file(path).unwrap();
        assert_eq!(status, 0, "{out}\n{err}");
        assert!(out.contains("return a0 * 3 + 7;") && !out.contains("halt_baddata"), "little={little}: {out}");
    }
}

/// The branch at 0x1004 is a PC read only when its target consumes the
/// inline data and cannot return into it. Check the actual call and
/// instruction ranges, even when the arithmetic simplifies identically.
fn pc_body(little: bool, code: &[u32]) -> serde_json::Value {
    let path = common::scratch_file("ppc-pc-flow", "elf");
    std::fs::write(&path, fixture::image_with_code(little, code)).unwrap();
    let (out, err, status) = common::run_kuna(&[
        "decompile", path.to_str().unwrap(), "bump", "--mode", "fast", "--json", "--tokens",
    ]);
    std::fs::remove_file(path).unwrap();
    assert_eq!(status, 0, "{out}\n{err}");
    let mut doc: serde_json::Value = serde_json::from_str(&out).unwrap();
    doc["functions"][0].take()
}

fn covers(f: &serde_json::Value, pc: u64) -> bool {
    f["ranges"].as_array().unwrap().iter().any(|r| {
        r["start"].as_u64().unwrap() <= pc && pc < r["end"].as_u64().unwrap()
    })
}

fn calls_helper(f: &serde_json::Value) -> bool {
    f["tokens"].as_array().unwrap().iter().any(|t| t["address"] == 0x1004 && t["kind"] == "function")
}

#[test]
fn a_load_in_the_last_slot_still_needs_a_return_check() {
    for little in [false, true] {
        for delay in [30, 31, 32] {
            // mflr r0; bcl; b continuation; mflr r9; ...; lwz r10,0(r9).
            // The two functions differ only after the load.
            let delta = 4 * (delay + 6);
            let mut code = vec![0x7c08_02a6, 0x429f_0009, 0x4800_0000 | delta, 0x7d28_02a6];
            code.extend(std::iter::repeat_n(0x3863_0001, delay as usize));
            code.push(0x8149_0000);
            for resumes in [true, false] {
                let end = if resumes {
                    [0x4e80_0020, 0x6000_0000, 0x6000_0000] // blr; nop; nop
                } else {
                    [0x7143_00ff, 0x7c08_03a6, 0x4e80_0020] // andi. r3,r10,255; mtlr r0; blr
                };
                let tail = [0x3863_0001, 0x7c08_03a6, 0x4e80_0020]; // addi r3,r3,1; mtlr r0; blr
                let f = pc_body(little, &[&code[..], &end, &tail].concat());
                let call = resumes || delay == 32;
                let text = f["code"].as_str().unwrap();
                assert_eq!(calls_helper(&f), call, "{delay} {little}: {text}");
                assert_eq!(covers(&f, 0x100c), !call, "{text}");
                assert_eq!(covers(&f, 0x1008 + u64::from(delta)), call, "{text}");
                assert!(text.contains(if call { "+ 1" } else if delay == 31 { "0x94" } else { "0x90" }), "{text}");
            }
        }
    }
}

#[test]
fn a_second_lr_read_can_supply_the_load() {
    check_literal(&[0x7d08_02a6, 0x7d28_02a6], &[]); // mflr r8; mflr r9
}

#[test]
fn a_temporary_lr_value_is_overwritten_before_return() {
    // li r9,1; mtlr r9; mflr r10
    check_literal(&[0x7d28_02a6], &[0x3920_0001, 0x7d28_03a6, 0x7d48_02a6]);
}

#[test]
fn source_fields_leave_the_literal_base_alone() {
    check_literal(&[0x7d28_02a6, 0x6128_0001], &[]); // ori r8,r9,1
    check_literal(&[0x7d28_02a6, 0x7d09_5214], &[]); // add r8,r9,r10
}

#[test]
fn a_string_load_can_end_before_the_literal_base() {
    check_literal(&[0x7d28_02a6, 0x7d03_24aa], &[]); // lswi r8,r3,4
    for little in [false, true] {
        let f = pc_body(little, &literal(&[0x7d28_02a6, 0x7d03_2caa], &[])); // five bytes reach r9
        assert!(calls_helper(&f), "{}", f["code"]);
    }
}

fn literal(before: &[u32], after: &[u32]) -> Vec<u32> {
    [
        &[0x7d88_02a6, 0x429f_0009, 7][..], // save caller LR in r12; bcl over 7
        before, &[0x8069_0000], after, // lwz r3,0(r9)
        &[0x7d88_03a6, 0x4e80_0020], // mtlr r12; blr
    ].concat()
}

fn check_literal(before: &[u32], after: &[u32]) {
    for little in [false, true] {
        let f = pc_body(little, &literal(before, after));
        assert!(!calls_helper(&f) && f["code"].as_str().unwrap().contains("return 7;"), "{}", f["code"]);
    }
}

/// The caller's LR is back from r12 before the jump, and a call replaces it.
/// Neither leaves the read address in LR.
#[test]
fn a_call_or_a_jump_after_the_load_does_not_make_the_read_a_call() {
    for after in [
        &[0x7d49_03a6, 0x4e80_0421][..],             // mtctr r10; bctrl
        &[0x7d88_03a6, 0x7d49_03a6, 0x4e80_0420][..], // mtlr r12; mtctr r10; bctr
    ] {
        for little in [false, true] {
            let f = pc_body(little, &literal(&[0x7d28_02a6], after));
            let text = f["code"].as_str().unwrap();
            assert!(!calls_helper(&f) && !text.contains("halt_baddata") && covers(&f, 0x1014), "{text}");
            assert!(!covers(&f, 0x1008), "{text}");
        }
    }
}

#[test]
fn two_pc_reads_can_reach_one_load() {
    for little in [false, true] {
        let f = pc_body(little, &literal(&[
            0x2c03_0000, 0x4182_000c, // cmpwi r3,0; beq shared
            0x429f_0009, 9,           // bcl over 9
            0x7d28_02a6,              // shared: mflr r9
        ], &[]));
        let text = f["code"].as_str().unwrap();
        assert!(!calls_helper(&f) && !text.contains("halt_baddata") && covers(&f, 0x1020), "{text}");
        assert!(!covers(&f, 0x1008) && !covers(&f, 0x1018), "{text}");
    }
}
