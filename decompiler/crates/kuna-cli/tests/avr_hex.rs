//! Use the same sparse AVR image as the browser. Bytes at 0x200 hold a
//! call, not the SRAM object its callee reads and writes.

use serde_json::Value;

use crate::common;
use common::{repo_root, run_kuna};

const PART: &str = "avr8:LE:16:default@32";
const LARGE: &str = "avr8:LE:16:atmega256";

fn flash() -> String {
    repo_root().join("integrations/web/test/fixtures/flash.hex").to_str().unwrap().to_owned()
}

fn ok(args: &[&str]) -> String {
    let (out, err, code) = run_kuna(args);
    assert_eq!(code, 0, "{args:?}: {err}\n{out}");
    out
}

fn rejected(args: &[&str], why: &str) {
    let (out, err, code) = run_kuna(args);
    assert_ne!(code, 0, "{args:?}: {out}");
    assert!(err.contains(why), "{args:?}: {err}");
}

fn doc(args: &[&str]) -> Value {
    let text = ok(args);
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{args:?}: {e}\n{text}"))
}

fn query(cmd: &str, args: &[&str]) -> Value {
    doc(&[&[cmd, &flash(), "--target", PART, "--json"][..], args].concat())
}

#[test]
fn processor_choice_depends_on_the_part_not_the_file_size() {
    let file = flash();
    let menu = doc(&["targets", &file, "--json"]);
    assert_eq!(menu["format"], "Intel HEX");
    assert_eq!(menu["segments"], serde_json::json!([
        {"start":0,"start_hex":"0x0","size":4},
        {"start":512,"start_hex":"0x200","size":46},
    ]));
    assert_eq!(menu["start"], Value::Null);
    assert!(menu["targets"].as_array().unwrap().iter().any(|p| p["id"] == PART && p["fits"] == true));
    rejected(&["functions", &file], "does not name its processor");
    rejected(&["decompile", &file, "0x107"], "does not name its processor");
    rejected(&["read", &file, "0", "--target", "x86:LE:64:default"], "not supported for Intel HEX");

    rejected(&["functions", &file, "--target", PART, "--slice", "arm64"], "--slice does not apply");
    rejected(&["functions", &file, "--target", PART, "--base", "0"], "--base requires --raw-image");
    rejected(&["functions", &file, "--target", PART, "--entry", "0"], "--entry requires --raw-image");

    // A start-linear record and RET above 128 KiB. Recognition is by content.
    let path = common::scratch_file("high-flash", "bin");
    let file = path.to_str().unwrap();
    std::fs::write(&path, ":020000040002F8\n:02010000089560\n:0400000500020100F4\n:00000001FF\n").unwrap();
    let menu = doc(&["targets", file, "--json"]);
    assert_eq!((&menu["start"], &menu["start_hex"]), (&0x20100.into(), &"0x20100".into()));
    let fits = |id: &str| menu["targets"].as_array().unwrap().iter().find(|p| p["id"] == id).unwrap()["fits"].as_bool().unwrap();
    assert!(!fits(PART));
    assert!(fits(LARGE));
    rejected(&["functions", file, "--target", PART], "reaches flash byte 0x20101");
    let list = doc(&["functions", file, "--target", LARGE, "--json"]);
    assert_eq!(list["functions"][0]["address_hex"], "0x10080", "{list}");
    let summary = doc(&["functions", file, "--target", LARGE, "--summary", "--json"]);
    assert_eq!(summary["summary"]["entry"]["address"], 0x10080, "{summary}");
    let project = common::scratch_file("boot-project", "dir");
    ok(&["decompile-project", file, "--target", LARGE, "-o", project.to_str().unwrap()]);
    let readme = std::fs::read_to_string(project.join("README.md")).unwrap();
    assert!(readme.contains("| Entry point | `0x10080` |"), "{readme}");
    std::fs::remove_dir_all(project).unwrap();
    let bytes = doc(&["read", file, "codebyte:0x20100", "--target", LARGE, "--bytes", "2", "--json"]);
    assert_eq!(bytes["hex"], "0895");
    std::fs::write(&path, ":02010000089561\n:00000001FF\n").unwrap();
    rejected(&["targets", file], "checksum mismatch");
    rejected(&["decompile-all", file, "--target", LARGE], "checksum mismatch");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn relative_jump_at_reset_wraps_in_the_selected_part() {
    let path = common::scratch_file("jump-back", "hex");
    std::fs::write(&path, ":02000000FECF31\n:00000001FF\n").unwrap(); // RJMP -2
    for (id, last_byte) in [("avr8:LE:16:default", "0x1ffe"), (PART, "0x7ffe"), (LARGE, "0x3fffe")] {
        let code = doc(&["disassemble", path.to_str().unwrap(), "0", "--target", id, "--count", "1", "--json"]);
        assert_eq!(code["instructions"][0]["operands"], last_byte, "{code}");
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn code_words_byte_view_and_missing_data_stay_distinct() {
    let file = flash();
    let raw = doc(&["read", &file, "0", "--raw-image", "--target", "avr8:LE:16:default", "--base", "0", "--bytes", "4", "--json"]);
    assert_eq!(raw["hex"], "3a303430"); // ASCII ":040", not a JMP
    for cmd in ["disassemble", "raw-pcode"] {
        rejected(&[cmd, &file, "codebyte:0x200", "--target", PART], "not the code space");
    }
    let code = query("disassemble", &["0x100-0x102"]);
    assert_eq!(code["instructions"][0]["address"], 0x100);
    assert_eq!(code["instructions"][0]["mnemonic"], "call");
    assert_eq!(code["instructions"][0]["size"], 4);
    let lift = query("raw-pcode", &["0x100", "--count", "1"]);
    assert_eq!(lift["instructions"][0]["bytes"], "0e940701");
    assert_eq!(lift["instructions"][0]["address"], 0x100);
    for place in ["0x100", "code:0x100", "codebyte:0x200"] {
        let bytes = query("read", &[place, "--bytes", "4"]);
        assert_eq!(bytes["hex"], "0e940701");
        assert_eq!(bytes["provenance"][0]["source"], "intel-hex");
        assert!(bytes["provenance"][0]["file_offset"].is_null());
    }
    let odd = query("read", &["codebyte:0x221", "--bytes", "13"]);
    assert_eq!(odd["target"]["space"], "codebyte");
    assert_eq!(odd["hex"], "68656c6c6f2c20666c61736800");
    let text = query("strings", &["--filter", "hello"]);
    assert_eq!(text["strings"][0]["text"], "hello, flash");
    assert_eq!(text["strings"][0]["address"], 0x110);
    assert_eq!(text["strings"][0]["address_byte_offset"], 1);
    assert_eq!(query("read", &["0", "--bytes", "64"])["hex"], "0c940001");
    for gap in ["0x2", "mem:0x200", "codebyte:0x4"] {
        rejected(&["read", &flash(), gap, "--target", PART], "no bytes mapped");
    }
}

#[test]
fn references_keep_each_end_in_its_own_space() {
    let refs = query("xrefs", &["--to", "mem:0x200"]);
    assert_eq!(refs["target"]["space"], "mem");
    let rows = refs["xrefs"].as_array().unwrap();
    for (at, kind) in [(0x107, "read"), (0x10a, "write")] {
        assert!(rows.iter().any(|r| r["from_address"] == at && r["kind"] == kind
            && r["to_space"] == "mem" && r["to_function"].is_null()
            && r["from_function"]["address"] == 0x107), "{refs}");
    }
    let calls = query("xrefs", &["--to", "0x107", "--kind", "call"]);
    assert_eq!(calls["xrefs"][0]["from_address"], 0x100, "{calls}");
    // Only the reset JMP names 0x100. Its body includes the LDS after the CALL.
    let reset = query("xrefs", &["--from", "0x100"]);
    assert!(reset["xrefs"].as_array().unwrap().iter().any(|r| r["from_address"] == 0x102
        && r["from_function"]["address"] == 0x100 && r["to_space"] == "mem" && r["to_address"] == 0x200), "{reset}");
    let from = query("xrefs", &["--from", "sub_107"]);
    assert!(from["xrefs"].as_array().unwrap().iter().any(|r| r["space"] == "mem" && r["address"] == 0x200));
    assert_eq!(query("xrefs", &["--to", "0x100", "--kind", "read"])["count"], 0);
    rejected(&["xrefs", &flash(), "--from", "mem:0x200", "--target", PART], "--from needs code");
}

#[test]
fn the_console_worker_graph_and_export_select_the_same_function() {
    let file = flash();
    let text = ok(&["decompile", &file, "0x107", "--target", PART]);
    assert!(text.contains("sub_107"), "{text}");
    for selected in [
        query("functions", &["--reachable-from", "0x107"]),
        query("decompile", &["0x107"]),
        query("decompile-all", &["--addr", "0x107", "--jobs", "2"]),
    ] {
        assert_eq!(selected["functions"][0]["address_hex"], "0x107", "{selected}");
    }
    let batch = query("decompile-all", &["--jobs", "2"]);
    let functions = batch["functions"].as_array().unwrap();
    for address in [0, 0x107] {
        assert!(functions.iter().any(|f| f["address"] == address && f["error"].is_null()), "{batch}");
    }
    let graph = doc(&["decompile-graph", &file, "--target", PART]);
    let bump = graph["functions"].as_array().unwrap().iter().find(|r| r["address"] == 0x107).unwrap();
    assert!(bump["assembly"].as_str().unwrap().starts_with("00000107"), "{bump}");
    assert!(graph["edges"].as_array().unwrap().iter().any(|e| e["calleeAddress"] == 0x107 && e["kind"] == "call"), "{graph}");
    let out = common::scratch_file("avr-flash", "dir");
    ok(&["decompile-project", &file, "--target", PART, "--addr", "0x107", "-o", out.to_str().unwrap()]);
    let asm = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "asm")).unwrap();
    let listing = std::fs::read_to_string(asm).unwrap();
    assert!(listing.contains("sub_107:  ; 0x107") && listing.contains("00000107:"), "{listing}");
    std::fs::remove_dir_all(out).unwrap();
}
