//! Site-specific no-return contracts on little-endian A32 instructions.
use crate::common::{run_kuna, scratch_file};
use serde_json::{json, Value};

fn arm(words: &[u32], options: &[&str]) -> (String, String, i32) {
    let path = scratch_file("noreturn", "bin");
    let bytes: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    std::fs::write(&path, bytes).unwrap();
    let mut args = vec![
        "raw-pcode",
        path.to_str().unwrap(),
        "0x10000",
        "--raw-image",
        "--base",
        "0x10000",
        "--target",
        "ARM:LE:32:v7",
        "--isa",
        "arm",
    ];
    args.extend(options);
    run_kuna(&args)
}

fn flow(words: &[u32], flags: &[&str], status: i32) -> Value {
    let (stdout, stderr, code) = arm(words, &[&["--follow", "--json"][..], flags].concat());
    assert_eq!(code, status, "{stderr}");
    serde_json::from_str(&stdout).unwrap()
}

const DATA: u32 = 0xffffffff;
const HALT: u32 = 0xeafffffe; // b .
const CALL: u32 = 0xeb000000; // bl .+8
const RET: u32 = 0xe12fff1e; // bx lr

#[test]
fn removes_only_the_matching_return_edge() {
    // cmp r0,#0; bxne lr; bl halt; .word -1; halt: b .
    let words = [0xe3500000, 0x112fff1e, CALL, DATA, HALT];
    let before = flow(&words, &[], 1);
    assert!(before.get("assumptions").is_none());
    assert_eq!(before["issues"][0]["reason"], "decode_error");
    assert_eq!(before["issues"][0]["address"], 0x1000c);
    assert_eq!(before["blocks"][1]["successors"][0]["kind"], "fallthrough");

    let contract = ["--noreturn", "0x10008", "0x10010"];
    let after = flow(&words, &contract, 0);
    assert_eq!(after["complete"], true);
    assert_eq!(after["instruction_count"], 3);
    assert_eq!(after["issues"], json!([]));
    assert_eq!(
        after["assumptions"],
        json!([{
            "kind": "noreturn", "site": 0x10008, "site_hex": "0x10008",
            "target": 0x10010, "target_hex": "0x10010",
        }])
    );
    let mut blocks = before["blocks"].clone();
    blocks[1]["successors"] = json!([]);
    assert_eq!(after["blocks"], blocks);
    let (text, _, code) = arm(&words, &["--follow", "--noreturn", "0x10008", "0x10010"]);
    assert_eq!(code, 0);
    assert!(
        text.contains("assume noreturn 0x10008 -> 0x10010"),
        "{text}"
    );
    assert_eq!(flow(&words, &[], 1)["blocks"], before["blocks"]);
    assert_eq!(arm(&words, &[]).2, 1);
    assert_eq!(arm(&words, &contract).2, 2);
}

#[test]
fn preserves_predicate_bypasses_and_other_branches_into_data() {
    // blne halt; .word -1; halt: b .
    let doc = flow(
        &[0x1b000000, DATA, HALT],
        &["--noreturn", "0x10000", "0x10008"],
        1,
    );
    assert_eq!(
        doc["blocks"][0]["successors"],
        json!([
            {"kind": "branch", "target": 0x10004, "target_hex": "0x10004"}
        ])
    );
    assert_eq!(doc["issues"][0]["address"], 0x10004);

    // bne data; bl halt; data: .word -1; halt: b .
    let words = [0x1a000000, CALL, DATA, HALT];
    let doc = flow(&words, &["--noreturn", "0x10004", "0x1000c"], 1);
    assert_eq!(doc["complete"], false);
    assert_eq!(doc["blocks"][1]["successors"], json!([]));
    assert_eq!(doc["issues"], flow(&words, &[], 1)["issues"]);
    assert_eq!(doc["issues"][0]["address"], 0x10008);
}

#[test]
fn contracts_are_per_site_even_for_two_calls_to_one_returning_function() {
    // bl callee; bl callee; bx lr; callee: bx lr
    let words = [0xeb000001, CALL, RET, RET];
    assert_eq!(flow(&words, &[], 0)["instruction_count"], 3);
    let doc = flow(&words, &["--noreturn", "0x10004", "0x1000c"], 0);
    assert_eq!(doc["instruction_count"], 2);
    assert_eq!(doc["complete"], true);
}

#[test]
fn rejects_unbound_ambiguous_and_indirect_calls() {
    let words = [CALL, RET, HALT];
    for (image, site, target) in [
        (words, "0x10000", "0x10004"),                   // wrong target
        (words, "0x10004", "0x10008"),                   // return
        (words, "0x10008", "0x10008"),                   // unreachable
        ([0xe12fff33, RET, HALT], "0x10000", "0x10008"), // blx r3
        ([0xeb000001, RET, HALT], "0x10000", "0x1000c"), // unmapped
    ] {
        let (out, err, code) = arm(&image, &["--follow", "--noreturn", site, target]);
        assert_eq!(code, 1, "{err}");
        assert!(
            out.is_empty() && err.contains("--noreturn") && err.contains(site),
            "{err}"
        );
    }
    for args in [
        &["--noreturn", "0x10000", "halt"][..],
        &["--noreturn", "bad", "0x10008"],
        &[
            "--noreturn",
            "0x10000",
            "0x10008",
            "--noreturn",
            "0x10000",
            "0x10004",
        ],
    ] {
        assert_eq!(arm(&words, &[&["--follow"][..], args].concat()).2, 2);
    }
}

#[test]
fn internal_skip_starts_a_new_block() {
    // bgezal a0,0x10006; ret5 lp; ret5 lp. The bypass is p-code-relative.
    let image = scratch_file("noreturn-nds", "bin");
    std::fs::write(&image, [0x4e, 0x0c, 0, 3, 0xdd, 0x9e, 0xdd, 0x9e]).unwrap();
    let (text, err, code) = run_kuna(&[
        "raw-pcode",
        image.to_str().unwrap(),
        "0x10000",
        "--raw-image",
        "--target",
        "NDS32:BE:32:default",
        "--base",
        "0x10000",
        "--follow",
        "--noreturn",
        "0x10000",
        "0x10006",
        "--json",
    ]);
    assert_eq!(code, 0, "{err}");
    let doc: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["complete"], true);
    assert_eq!(
        doc["blocks"][0]["instructions"].as_array().unwrap().len(),
        1
    );
    assert_eq!(doc["blocks"][0]["successors"][0]["target"], 0x10004);
    assert_eq!(doc["blocks"][1]["start"], 0x10004);
}
#[test]
fn te_section_bounds_accept_only_mapped_calls() {
    use kuna_analysis::loadimage_te::synthetic::TeImage;
    for (word, target, status) in [(CALL, "0x401008", 0), (CALL + 1, "0x40100c", 1)] {
        let code: Vec<_> = [word, DATA, HALT]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let image = scratch_file("noreturn", "te");
        std::fs::write(&image, TeImage::arm(&code).build()).unwrap();
        let (text, err, rc) = run_kuna(&[
            "raw-pcode",
            image.to_str().unwrap(),
            "0x401000",
            "--follow",
            "--noreturn",
            "0x401000",
            target,
            "--json",
        ]);
        assert_eq!(rc, status, "{err}");
        if status == 0 {
            assert_eq!(
                serde_json::from_str::<Value>(&text).unwrap()["complete"],
                true
            );
        } else {
            assert!(err.contains("not mapped"), "{err}");
        }
    }
}
