//! Every batch item must agree with a separate process, including errors.
use crate::common::{fixture, run_kuna, scratch_file};
use serde_json::Value;

fn compare(shared: &[&str], requests: &[&[&str]]) -> Value {
    let raw = shared[0] == "raw-pcode";
    let mut batch = shared.to_vec();
    batch.push("--batch");
    for request in requests {
        batch.push(if raw { "--walk" } else { "--to" });
        batch.extend(request.iter().copied());
    }
    let (out, err, status) = run_kuna(&batch);
    let doc: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{err}: {e}"));
    let items = doc["results"].as_array().unwrap();
    assert_eq!(items.len(), requests.len());
    let mut expected = 0;
    let mut diagnostics = String::new();
    for (index, (item, request)) in items.iter().zip(requests).enumerate() {
        let mut args = shared.to_vec();
        if !raw {
            args.push("--to");
        }
        args.extend(request.iter().copied());
        let (text, stderr, code) = run_kuna(&args);
        diagnostics.push_str(&stderr);
        expected = expected.max(code);
        assert_eq!(item["index"], index);
        assert_eq!(item["request"], request[0]);
        assert_eq!(item["status"], code, "{args:?}: {item}");
        let single = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap()
        };
        assert_eq!(item["result"], single, "{args:?}");
        if code == 0 {
            assert!(item["error"].is_null());
        } else {
            assert!(stderr.contains(item["error"].as_str().unwrap()), "{stderr}");
        }
    }
    assert_eq!(status, expected);
    assert_eq!(err, diagnostics);
    doc
}

#[test]
fn names_addresses_aliases_and_unseeded_targets_keep_their_own_references() {
    let file = fixture("fauxware");
    let doc = compare(
        &["xrefs", &file, "--json"],
        &[
            &["main"],
            &["unknown-symbol"],
            &["puts"],
            &["0x601000"],
            &["0x40071e"],
            &["authenticate"],
            &["main"],
        ],
    );
    let rows = &doc["results"];
    assert_eq!(rows[1]["status"], 1);
    assert!(!rows[2]["result"]["target"]["aliases"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(rows[0]["result"], rows[6]["result"]);
    compare(
        &["xrefs", &file, "--json", "--kind", "call"],
        &[&["main"], &["0x400664"]],
    );
}

#[test]
fn overlapping_walks_keep_their_limits_and_resolve_after_a_failed_lookup() {
    let file = fixture("fauxware");
    let doc = compare(
        &["raw-pcode", &file, "--follow", "--json"],
        &[
            &["main", "--count", "1"],
            &["unknown-symbol"],
            &["0x40071d-0x400721"],
            &["main", "--bytes", "1"],
            &["main"],
            &["main", "--count", "1"],
        ],
    );
    assert_eq!(
        doc["results"][0]["result"]["issues"][0]["reason"],
        "instruction_limit"
    );
    assert_eq!(doc["results"][1]["status"], 1);
    assert_eq!(doc["results"][2]["status"], 0);
}

#[test]
fn assumptions_and_partial_decode_failures_are_local_to_one_walk() {
    let image = scratch_file("batch-arm", "bin");
    // bl halt; .word -1; halt: b .
    let bytes: Vec<_> = [0xeb000000_u32, 0xffffffff, 0xeafffffe]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    std::fs::write(&image, bytes).unwrap();
    let doc = compare(
        &[
            "raw-pcode",
            image.to_str().unwrap(),
            "--raw-image",
            "--target",
            "ARM:LE:32:v7",
            "--base",
            "0x10000",
            "--isa",
            "arm",
            "--follow",
            "--json",
        ],
        &[
            &["0x10000", "--noreturn", "0x10000", "0x10008"],
            &["0x10000"],
            &["0x10000", "--noreturn", "0x10000", "0x10004"],
            &["0x10008"],
            &["0x10000"],
        ],
    );
    let rows = &doc["results"];
    assert_eq!(rows[0]["result"]["complete"], true);
    assert_eq!(rows[1]["result"]["issues"][0]["reason"], "decode_error");
    assert!(rows[2]["result"].is_null());
    assert_eq!(rows[3]["result"]["complete"], true);
}

#[test]
fn batching_is_explicit_and_rejects_unsupported_combinations() {
    let file = fixture("fauxware");
    for flags in [
        &["xrefs", &file, "--to", "main", "--to", "puts", "--json"][..],
        &["xrefs", &file, "--batch", "--from", "main", "--json"],
        &["xrefs", &file, "--batch", "--to", "main"],
        &["raw-pcode", &file, "main", "puts", "--follow", "--json"],
        &["raw-pcode", &file, "--json", "--batch", "--walk", "main"],
        &["raw-pcode", &file, "--follow", "--batch", "--walk", "main"],
        &[
            "raw-pcode",
            &file,
            "--follow",
            "--json",
            "--batch",
            "--walk",
            "main",
            "--isa",
            "arm",
        ],
        &[
            "raw-pcode",
            &file,
            "--follow",
            "--json",
            "--count",
            "2",
            "--batch",
            "--walk",
            "main",
        ],
    ] {
        assert_eq!(run_kuna(flags).2, 2, "{flags:?}");
    }
}

#[test]
fn a_thumb_pointer_cannot_change_the_next_walk_at_the_same_address() {
    let image = fixture("arm_interwork_le32");
    let doc = compare(
        &["raw-pcode", &image, "--json", "--follow"],
        &[
            &["0x2000000", "--count", "1"],
            &["0x2000001", "--count", "1"],
            &["0x2000000", "--count", "1"],
        ],
    );
    let rows = &doc["results"];
    assert_eq!(rows[0]["result"]["blocks"][0]["instructions"][0]["size"], 4);
    assert_eq!(rows[1]["result"]["blocks"][0]["instructions"][0]["size"], 2);
    assert_eq!(rows[0]["result"], rows[2]["result"]);
}

#[test]
fn unmapped_neighbors_stay_unmapped_after_a_read_at_the_segment_end() {
    let file = fixture("fauxware");
    let doc = compare(
        &["raw-pcode", &file, "--follow", "--json"],
        &[
            &["0x400a70", "--count", "1"],
            &["0x400a80", "--count", "1"],
            &["0x400a70", "--count", "1"],
        ],
    );
    assert_eq!(doc["results"][1]["status"], 1);
}

#[test]
fn a_malformed_raw_operand_rejects_the_whole_batch() {
    let (text, _, status) = run_kuna(&[
        "raw-pcode",
        &fixture("fauxware"),
        "--raw-image",
        "--target",
        "ARM:LE:32:v7",
        "--base",
        "0x10000",
        "--isa",
        "arm",
        "--follow",
        "--json",
        "--batch",
        "--walk",
        "0x10000",
        "--count",
        "1",
        "--walk",
        "main",
    ]);
    assert_eq!(status, 2);
    assert!(text.is_empty());
}

#[test]
fn a_missing_input_is_a_runtime_failure_in_every_mode() {
    let missing = scratch_file("missing", "elf");
    for mode in ["auto", "reliable"] {
        let (_, err, status) = run_kuna(&[
            "raw-pcode",
            missing.to_str().unwrap(),
            "--mode",
            mode,
            "--follow",
            "--json",
            "--batch",
            "--walk",
            "main",
        ]);
        assert_eq!(status, 1, "{err}");
        assert!(!err.contains("usage:"), "{err}");
    }
}

#[test]
fn shared_flags_after_a_walk_are_never_applied_to_the_whole_batch() {
    let file = fixture("fauxware");
    for flag in ["--image", "--member", "--follow-images"] {
        let (text, err, code) = run_kuna(&[
            "raw-pcode",
            &file,
            "--follow",
            "--json",
            "--batch",
            "--walk",
            "main",
            "--walk",
            "authenticate",
            flag,
            "1",
        ]);
        assert_eq!(code, 2, "{err}");
        assert!(text.is_empty(), "{text}");
    }
}

#[test]
fn dyld_lookups_cannot_widen_a_neighbors_image_selection() {
    let cache = fixture("dyld_cache_arm64e/dyld_shared_cache_arm64e");
    let (text, err, code) = run_kuna(&[
        "xrefs",
        &cache,
        "--image",
        "libcaller",
        "--follow-images",
        "1",
        "--batch",
        "--to",
        "0x180001800",
        "--to",
        "0x180002800",
        "--json",
    ]);
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("--follow-images 0") && text.is_empty(),
        "{err}"
    );
    compare(
        &[
            "xrefs",
            &cache,
            "--image",
            "libcaller+libcallee",
            "--follow-images",
            "0",
            "--json",
        ],
        &[&["0x180001800"], &["0x180002800"]],
    );
}

#[allow(dead_code)]
#[path = "fixtures/ppc32_import_fixture.rs"]
mod pic;

#[test]
fn only_a_proof_dependent_lookup_is_unsupported() {
    let mut fixture = pic::Fixture::new(pic::Plt::Short);
    fixture.pic_collision = true;
    let path = scratch_file("batch-pic", "so");
    std::fs::write(&path, fixture.bytes()).unwrap();
    let file = path.to_str().unwrap();
    let shared = ["xrefs", file, "--json", "--option", "ppc32picimports", "on"];
    let pointers = [&shared[..], &["--kind", "pointer"]].concat();
    let (text, note, code) = run_kuna(
        &[
            &pointers[..],
            &["--batch", "--to", "check", "--to", "extra"],
        ]
        .concat(),
    );
    assert_eq!(code, 0, "{note}");
    let rows = &serde_json::from_str::<Value>(&text).unwrap()["results"];
    for (i, name) in ["check", "extra"].iter().enumerate() {
        let (single, err, code) = run_kuna(&[&pointers[..], &["--to", name]].concat());
        assert_eq!(code, 0, "{err}");
        // The loader's image-wide PIC hint appears once per invocation.
        assert_eq!(note, err);
        assert_eq!(
            rows[i]["result"],
            serde_json::from_str::<Value>(&single).unwrap()
        );
    }
    let (text, err, code) = run_kuna(
        &[
            &shared[..],
            &["--batch", "--to", "check", "--to", "extra", "--to", "check"],
        ]
        .concat(),
    );
    assert_eq!(code, 1, "{err}");
    let rows = &serde_json::from_str::<Value>(&text).unwrap()["results"];
    assert_eq!(rows[0]["status"], 0);
    assert!(rows[1]["error"].as_str().unwrap().contains("scoped PPC32"));
    assert_eq!(rows[0]["result"], rows[2]["result"]);
}

#[test]
fn a_request_named_like_an_archive_is_a_failed_lookup() {
    let file = fixture("fauxware");
    let archive = crate::common::repo_root().join("tests/fixtures/flirt/make/libthree.a");
    assert!(archive.is_file());
    for (command, flag) in [("xrefs", "--to"), ("raw-pcode", "--walk")] {
        let mut args = vec![command, &file, "--json"];
        if command == "raw-pcode" {
            args.push("--follow");
        }
        args.extend([
            "--batch",
            flag,
            "main",
            flag,
            archive.to_str().unwrap(),
            flag,
            "main",
        ]);
        let (text, err, code) = run_kuna(&args);
        assert_eq!(code, 1, "{err}");
        let rows = &serde_json::from_str::<Value>(&text).unwrap()["results"];
        assert_eq!(rows[0]["status"], 0);
        assert_eq!(rows[1]["status"], 1);
        assert_eq!(rows[0]["result"], rows[2]["result"]);
    }
}

#[test]
fn arm_frame_recovery_does_not_replace_the_next_querys_context() {
    let file = fixture("arm_frame_pool_le32");
    let doc = compare(
        &[
            "xrefs",
            &file,
            "--json",
            "--option",
            "armframes",
            "on",
            "--option",
            "funcstart_patterns",
            "on",
            "--kind",
            "call",
        ],
        &[&["0x1100"], &["0x1104"], &["0x1100"]],
    );
    assert_eq!(doc["results"][0]["status"], 0);
    assert_eq!(doc["results"][0]["result"], doc["results"][2]["result"]);
}

#[test]
fn only_the_input_can_select_a_dyld_cache() {
    let file = fixture("fauxware");
    let cache = fixture("dyld_cache_arm64e/dyld_shared_cache_arm64e");
    let doc = compare(
        &["xrefs", &file, "--image", "libcaller", "--json"],
        &[&["main"], &[&cache], &["0x180002800"]],
    );
    assert_eq!(doc["results"][0]["status"], 0);
    assert_eq!(doc["results"][1]["status"], 1);
}

#[test]
fn method_lookups_can_precede_a_native_target() {
    let file = fixture("arm_frame_pool_le32");
    let method = "Lsample/Example;->run()V";
    let doc = compare(
        &[
            "xrefs",
            &file,
            "--json",
            "--kind",
            "java-call",
            "--option",
            "funcstart_patterns",
            "on",
        ],
        &[&[method], &["0x1100"], &[method]],
    );
    assert_eq!(doc["results"][0]["result"]["target"]["kind"], "java-method");
}
