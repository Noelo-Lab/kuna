//! Check the address of a reload independently of what bytes it will read.
use crate::common;
use serde_json::Value;

#[path = "common/arm_images.rs"]
#[allow(dead_code)]
mod arm_images;

fn slot(pointer: u32, store: u32, origin: &str) -> Value {
    let code: [u32; 10] = [
        0xe92d4010, // push {r4,lr}
        0xe24dd008, // sub sp,sp,#8
        0xe58d0004, // str r0,[sp,#4]
        pointer, 0xeb000002, // bl touch
        0xe59d0004, // ldr r0,[sp,#4]
        0xe28dd008, // add sp,sp,#8
        0xe8bd8010, // pop {r4,pc}
        store, 0xe12fff1e, // bx lr
    ];
    from_code(&code, &[(0, "sample", 32), (32, "touch", 8)], origin)
}

fn from_code(code: &[u32], functions: &[(u64, &str, u64)], origin: &str) -> Value {
    let bytes: Vec<_> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
    let path = common::scratch_file("arm-slot", "elf");
    std::fs::write(&path, arm_images::elf(&bytes, &[(0, "$a")], functions)).unwrap();
    let (out, err, status) = common::run_kuna(&[
        "arm-effects",
        path.to_str().unwrap(),
        "sample",
        "--slot",
        origin,
        "--json",
    ]);
    assert_eq!(status, 0, "{err}");
    let doc: Value = serde_json::from_str(&out).unwrap();
    doc["slot"].clone()
}

#[test]
fn one_byte_prevents_whole_word_preservation_but_the_read_still_matches() {
    for (pointer, preserved) in [
        (0xe1a0000d, true),  // mov r0, sp
        (0xe28d0002, true),  // add r0, sp, #2
        (0xe28d0004, false), // add r0, sp, #4
    ] {
        let row = slot(pointer, 0xe5c01001, "r0"); // strb r1, [r0, #1]
        assert_eq!(row["preserved"], preserved, "{row}");
        assert_eq!(row["same_location"], true);
        assert_eq!(row["sp_restored"], true);
        assert_eq!(row["paths"][0]["slot_from_call_sp"], 4);
    }
}

#[test]
fn the_saved_link_and_data_word_are_separate() {
    // Pass sp + 12 and write byte 13, within the saved link.
    let link = slot(0xe28d000c, 0xe5c01001, "lr");
    assert_eq!(link["sp_restored"], true);
    assert_eq!(link["same_location"], true);
    assert_eq!(link["preserved"], false);
    assert_eq!(link["paths"][0]["reasons"][0], "overlapping write");
    assert_eq!(slot(0xe28d000c, 0xe5c01001, "r0")["preserved"], true);
}

#[test]
fn read_only_is_distinct_from_an_unbound_alias_or_unknown_effects() {
    for (op, preserved) in [
        (0xe5d01001, true),  // ldrb r1,[r0,#1]
        (0xe5c21001, false), // strb r1,[r2,#1]
        (0xe7c01002, false), // strb r1,[r0,r2]
        (0xe5820000, false), // publish the pointer through r2
    ] {
        let row = slot(0xe28d0004, op, "r0");
        assert_eq!(row["same_location"], true);
        assert_eq!(row["preserved"], preserved, "{row}");
    }
}

const BX_LR: u32 = 0xe12fff1e;

#[test]
fn a_callee_that_moves_sp_invalidates_the_physical_reload() {
    let r = from_code(
        &[0xe92d4001, 0xeb000000, 0xe8bd8001, 0xe24dd008, BX_LR],
        &[(0, "sample", 12), (12, "other", 8)],
        "r0",
    );
    assert_eq!(r["same_location"], false, "{r}");
    assert_eq!(r["sp_restored"], false);
}

#[test]
fn pop_pc_through_an_interworking_temporary_reloads_lr() {
    // push {lr}, bl leaf, ldr pc,[sp],#4
    let r = from_code(
        &[0xe52de004, 0xeb000000, 0xe49df004, BX_LR],
        &[(0, "sample", 12), (12, "leaf", 4)],
        "lr",
    );
    assert_eq!(r["preserved"], true, "{r}");
}

#[test]
fn unrelated_load_into_the_saved_register_is_not_a_reload() {
    // push {r4,lr}, ldr r4,[r0], bl leaf, pop {r4,pc}
    let r = from_code(
        &[0xe92d4010, 0xe5904000, 0xeb000000, 0xe8bd8010, BX_LR],
        &[(0, "sample", 16), (16, "leaf", 4)],
        "r4",
    );
    assert_eq!(r["preserved"], true, "{r}");
}

#[test]
fn balanced_tail_return_restores_sp() {
    // push {r4,lr}, bl leaf, pop {r4,lr}, b leaf
    let r = from_code(
        &[0xe92d4010, 0xeb000001, 0xe8bd4010, 0xeaffffff, BX_LR],
        &[(0, "sample", 16), (16, "leaf", 4)],
        "lr",
    );
    assert_eq!(r["preserved"], true, "{r}");
    assert_eq!(r["sp_restored"], true, "{r}");
}

#[test]
fn one_open_path_does_not_erase_a_proven_sibling() {
    // push {r0,lr}, beq other, bl leaf, pop {r0,pc}, other: bl missing, pop {r0,pc}
    let r = from_code(
        &[
            0xe92d4001, 0x0a000001, 0xeb000002, 0xe8bd8001, 0xeb000001, 0xe8bd8001, BX_LR, BX_LR,
        ],
        &[(0, "sample", 24), (24, "leaf", 4)],
        "r0",
    );
    assert_eq!(r["preserved"], false, "{r}");
    assert_eq!(r["paths"][0]["preserved"], true, "{r}");
    assert_eq!(r["paths"][1]["preserved"], false, "{r}");
}
