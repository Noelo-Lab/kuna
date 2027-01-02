//! Evidence across symbol boundaries, independent of host cross tools.
use crate::common;
use serde_json::Value;

#[path = "common/arm_images.rs"]
#[allow(dead_code)]
mod arm_images;

const BX_LR: u32 = 0xe12fff1e;
const ADD4: u32 = 0xe2800004; // add r0, r0, #4
const STORE3: u32 = 0xe5c01003; // strb r1, [r0, #3]

fn query(code: &[u32], functions: &[(u64, &str, u64)]) -> Value {
    let bytes: Vec<_> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
    let path = common::scratch_file("arm-effects", "elf");
    std::fs::write(&path, arm_images::elf(&bytes, &[(0, "$a")], functions)).unwrap();
    let (out, err, status) =
        common::run_kuna(&["arm-effects", path.to_str().unwrap(), "sample", "--json"]);
    assert_eq!(status, 0, "{err}");
    serde_json::from_str(&out).unwrap()
}

#[test]
fn a_tail_transfer_rebases_the_store_and_keeps_the_sites() {
    let doc = query(
        &[ADD4, 0xeaffffff, STORE3, BX_LR],
        &[(0, "sample", 8), (8, "put", 8)],
    );
    assert_eq!(doc["complete"], true, "{doc}");
    let store = &doc["writes"][0];
    assert_eq!(store["base"], "r0");
    assert_eq!(store["offset"], 7);
    assert_eq!(store["width"], 1);
    assert_eq!(store["site"], 0x10008);
    assert_eq!(store["chain"][0]["kind"], "tail");
    assert_eq!(store["chain"][0]["site"], 0x10004);
    assert_eq!(store["chain"][0]["target"], 0x10008);
}

#[test]
fn direct_call_has_private_saves_and_a_conditional_argument_write() {
    // push {r4,lr}, add, bl put, pop {r4,pc}, cmp r1,#0, strbne, bx lr
    let doc = query(
        &[
            0xe92d4010, ADD4, 0xeb000000, 0xe8bd8010, 0xe3510000, 0x15c01003, BX_LR,
        ],
        &[(0, "sample", 16), (16, "put", 12)],
    );
    // The argument may alias the saved link. Retain the observations.
    assert_eq!(doc["complete"], false, "{doc}");
    assert_eq!(doc["paths"].as_array().unwrap().len(), 3);
    assert_ne!(doc["paths"][0]["choices"], doc["paths"][1]["choices"]);
    let writes = doc["observed_writes"].as_array().unwrap();
    assert_eq!(writes.len(), 3);
    assert_eq!(writes[0]["region"], "local_frame");
    assert_eq!(writes[2]["offset"], 7);
    assert_eq!(writes[2]["chain"][0]["kind"], "call");
    assert_eq!(doc["reads"].as_array().unwrap().len(), 2);
}

#[test]
fn a_complete_empty_write_set_requires_all_effects_to_be_bound() {
    let doc = query(&[0xe5d01002, BX_LR], &[(0, "sample", 8)]); // ldrb r1, [r0, #2]
    assert_eq!(doc["writes"], serde_json::json!([]), "{doc}");
    assert_eq!(doc["reads"][0]["offset"], 2);
    for code in [
        [0xe12fff12, BX_LR], // bx r2
        [0xe7c01002, BX_LR], // strb r1, [r0, r2]
        [0xe5820000, BX_LR], // str r0, [r2]
        [0xebfffffe, BX_LR], // bl sample
        [0xeafffffe, BX_LR], // b .
        [0xef000000, BX_LR], // svc
    ] {
        let doc = query(&code, &[(0, "sample", 8)]);
        assert_eq!(doc["complete"], false, "{doc}");
        assert!(doc["writes"].is_null());
        assert!(doc["unresolved"][0].is_object() || doc["escapes"][0].is_object());
    }
}

#[test]
fn a_body_must_match_one_extent_and_mode() {
    for extra in [
        vec![],
        vec![(8, "p", 8), (8, "q", 4)],
        vec![(9, "thumb", 8)],
    ] {
        let mut functions = vec![(0, "sample", 8)];
        functions.extend(extra);
        let doc = query(&[STORE3, 0xeaffffff, STORE3, BX_LR], &functions);
        assert_eq!(doc["complete"], false, "{doc}");
        assert!(doc["writes"].is_null());
        assert_eq!(doc["observed_writes"][0]["site"], 0x10000);
        assert_eq!(doc["unresolved"][0]["chain"][0]["site"], 0x10004);
    }
}

#[test]
fn return_opcode_alone_cannot_close_a_path() {
    for code in [
        vec![0xe8908002],                         // ldmia r0, {r1,pc}
        vec![0xe1a0e000, BX_LR],                  // mov lr,r0
        vec![0xe92d4010, 0xe5cd0004, 0xe8bd8010], // replace a byte of the saved link
    ] {
        let doc = query(&code, &[(0, "sample", 4 * code.len() as u64)]);
        assert!(doc["writes"].is_null(), "{doc}");
    }
}

#[test]
fn conditional_tail_and_nop_retain_the_other_body() {
    // nop, bne put, bx lr. The other body is outside this symbol.
    let doc = query(
        &[0xe320f000, 0x1a000000, BX_LR, STORE3, BX_LR],
        &[(0, "sample", 12), (12, "put", 8)],
    );
    assert_eq!(doc["complete"], true, "{doc}");
    assert_eq!(doc["entry_hex"], "0x10000");
    assert_eq!(doc["writes"][0]["site_hex"], "0x1000c");
    assert_eq!(doc["writes"][0]["chain"][0]["target_hex"], "0x1000c");
}

#[test]
fn an_earlier_thumb_extent_still_owns_its_bytes() {
    let doc = query(&[BX_LR, BX_LR], &[(1, "other", 8), (4, "sample", 4)]);
    assert_eq!(doc["complete"], false, "{doc}");
}

#[test]
fn private_pointer_spill_does_not_publish_the_frame() {
    let doc = query(
        &[0xe24dd008, 0xe58dd000, 0xe28dd008, BX_LR],
        &[(0, "sample", 16)],
    );
    assert_eq!(doc["complete"], true, "{doc}");
    assert_eq!(doc["escapes"], serde_json::json!([]));
}

#[test]
fn mixed_instruction_and_data_order_is_refused() {
    let mut data = arm_images::elf(&BX_LR.to_le_bytes(), &[], &[(0, "sample", 4)]);
    data[38] |= 0x80; // EF_ARM_BE8 in e_flags
    let path = common::scratch_file("arm-be8", "elf");
    std::fs::write(&path, data).unwrap();
    let (_, err, status) = common::run_kuna(&["arm-effects", path.to_str().unwrap(), "sample"]);
    assert_eq!(status, 1, "{err}");
    assert!(err.contains("BE8"), "{err}");
}

#[test]
fn direct_blx_cannot_bind_an_a32_body() {
    let doc = query(
        &[0xe92d4010, 0xfa000000, 0xe8bd8010, BX_LR],
        &[(0, "sample", 12), (12, "other", 4)],
    );
    assert_eq!(doc["complete"], false, "{doc}");
    assert!(
        doc["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["reason"] == "mode-changing call"),
        "{doc}"
    );
}

#[test]
fn caller_local_storage_stays_private_in_a_child() {
    // Save the link, reserve 8 bytes, pass SP, and store r1 through r0.
    let doc = query(
        &[
            0xe92d4010, 0xe24dd008, 0xe1a0000d, 0xeb000001, 0xe28dd008, 0xe8bd8010, 0xe5801000,
            BX_LR,
        ],
        &[(0, "sample", 24), (24, "put", 8)],
    );
    assert_eq!(doc["complete"], true, "{doc}");
    assert_eq!(doc["writes"][2]["region"], "local_frame");
}

#[test]
fn adjacent_conditional_tail_contributes_even_on_open_fallthrough() {
    let doc = query(
        &[0x1affffff, STORE3, BX_LR],
        &[(0, "sample", 4), (4, "put", 8)],
    );
    assert_eq!(doc["observed_writes"][0]["site_hex"], "0x10004", "{doc}");
}

#[test]
fn the_link_survives_a_copy_before_bx() {
    let doc = query(&[0xe1a0c00e, 0xe12fff1c], &[(0, "sample", 8)]);
    assert_eq!(doc["writes"], serde_json::json!([]), "{doc}");
}

#[test]
fn an_oversized_claim_still_overlaps_later_functions() {
    let doc = query(&[BX_LR, BX_LR], &[(0, "other", 12), (4, "sample", 4)]);
    assert_eq!(doc["complete"], false, "{doc}");
}

#[test]
fn an_argument_store_may_clobber_a_saved_link() {
    let doc = query(
        &[0xe92d4010, 0xeb000000, 0xe8bd8010, STORE3, BX_LR],
        &[(0, "sample", 12), (12, "put", 8)],
    );
    assert_eq!(doc["complete"], false, "{doc}");
    assert_eq!(doc["observed_writes"][2]["base"], "r0");
}

#[test]
fn a_callee_imbalance_invalidates_the_callers_sp() {
    let doc = query(
        &[0xe92d4010, 0xeb000000, 0xe8bd8010, 0xe24dd008, BX_LR],
        &[(0, "sample", 12), (12, "other", 8)],
    );
    assert!(doc["paths"][1]["final_sp"].is_null(), "{doc}");
}

#[test]
fn single_pop_into_pc_has_an_architectural_destination() {
    let doc = query(&[0xe52de004, 0xe49df004], &[(0, "sample", 8)]);
    assert_eq!(doc["reads"][0]["register"], "pc", "{doc}");
    assert_eq!(doc["complete"], true);
}

#[test]
fn a_budget_cut_retains_the_prefix_without_closing_the_write_set() {
    for (op, count, reason) in [
        (0xe320f000, 256, "loop or instruction budget"), // nop
        (0x11a00000, 33, "path budget"),                 // movne r0,r0
    ] {
        let mut code = vec![STORE3];
        code.extend(std::iter::repeat_n(op, count));
        code.push(BX_LR);
        let doc = query(&code, &[(0, "sample", code.len() as u64 * 4)]);
        assert!(doc["writes"].is_null());
        assert_eq!(doc["observed_writes"][0]["offset"], 3);
        assert_eq!(doc["unresolved"][0]["reason"], reason);
        assert!(doc["paths"].as_array().unwrap().len() <= 33);
    }
}
