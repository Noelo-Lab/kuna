//! Caller ownership follows reachable blocks across independently established entries.

use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

#[test]
fn discontiguous_callers_keep_their_calls_in_both_query_directions() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("xref-bodies-{}.elf", std::process::id()));
    for (endian, target) in [("little", "ARM:LE:32:v8"), ("big", "ARM:BE:32:v8")] {
        assert!(Command::new("python3")
            .arg(root.join("../kuna-analysis/tests/fixtures/arm_xref_bodies.py"))
            .arg(&path)
            .arg(endian)
            .status()
            .unwrap()
            .success());
        for (direction, entry) in [("--from", "0x1500"), ("--to", "0x1100")] {
            let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
                .args([
                    "xrefs",
                    path.to_str().unwrap(),
                    direction,
                    entry,
                    "--json",
                    "--kind",
                    "call",
                    "--target",
                    target,
                    "--isa",
                    "arm",
                    "--option",
                    "aif",
                    "off",
                    "--option",
                    "funcstart_patterns",
                    "on",
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
            let calls = doc["xrefs"].as_array().unwrap();
            assert_eq!(calls.len(), 1, "{endian} {direction}: {doc}");
            assert_eq!(calls[0]["from_address"], 0x1750);
            assert_eq!(calls[0]["to_address"], 0x1100);
            assert_eq!(calls[0]["from_function"]["address"], 0x1500);
        }
    }
    std::fs::remove_file(path).unwrap();
}

/// Code past a switch table the walk cannot read stays with its sized symbol.
///
/// `i386_pie_nl` keeps its `.symtab`. The switch in `xstrtoimax` (`[0x4470,
/// 0x4f27)`) goes through a table the walk does not read, and the gap walk accepts
/// `0x4c89`, a case past it that opens with a prologue shape. Taken as an entry, it
/// would own the `__assert_fail` call at `0x4f1d` that `xstrtoimax` makes.
#[test]
fn a_gap_walk_start_inside_a_sized_symbol_does_not_take_its_calls() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../kuna-analysis/tests/fixtures/i386_pie_nl");
    let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args([
            "xrefs",
            path.to_str().unwrap(),
            "--to",
            "__assert_fail",
            "--kind",
            "call",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    let call = doc["xrefs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|call| call["from_address"] == 0x4f1d)
        .unwrap_or_else(|| panic!("the call at 0x4f1d is decoded: {doc}"));
    assert_eq!(call["from_function"]["name"], "xstrtoimax", "{doc}");
}

/// A gap-walk start inside a sized symbol is that symbol's own code, decoded.
///
/// In `interior_xref_arm_le32`, `dispatch` (`[0x10270, 0x102b0)`) jumps through
/// `add pc, pc, r3` to a case at `0x10284` that the walk cannot reach. The gap
/// walk accepts the case, which forms `message` at `0x10290` and calls `sink` at
/// `0x10294`; both rows belong to `dispatch`, and no `sub_` function is made.
/// The `$d` words at `0x102a0` decode as the same case calling `decoy`, and they
/// stay data. The answer is the same whether or not reachable bodies decide the
/// owners (`funcstart_patterns`).
#[test]
fn a_gap_walk_start_inside_a_sized_symbol_is_walked_as_its_code() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../kuna-analysis/tests/fixtures/interior_xref_arm_le32");
    for patterns in ["on", "off"] {
        let query = |direction: &str, target: &str| -> Value {
            let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
                .args([
                    "xrefs",
                    path.to_str().unwrap(),
                    direction,
                    target,
                    "--json",
                    "--option",
                    "funcstart_patterns",
                    patterns,
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice(&output.stdout).unwrap()
        };
        for (target, from) in [("0x102b4", 0x10290), ("sink", 0x10294)] {
            let doc = query("--to", target);
            let rows = doc["xrefs"].as_array().unwrap();
            assert_eq!(rows.len(), 1, "{patterns} {target}: {doc}");
            assert_eq!(rows[0]["from_address"], from, "{patterns} {target}: {doc}");
            assert_eq!(rows[0]["from_function"]["name"], "dispatch", "{patterns} {target}: {doc}");
            assert_eq!(rows[0]["from_function"]["address"], 0x10270, "{patterns} {target}: {doc}");
        }
        let doc = query("--to", "decoy");
        assert_eq!(doc["xrefs"].as_array().unwrap().len(), 0, "{patterns}: {doc}");
        let doc = query("--from", "dispatch");
        let calls: Vec<_> = doc["xrefs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["kind"] == "call")
            .map(|row| (row["from_address"].clone(), row["to_function"]["name"].clone()))
            .collect();
        assert_eq!(calls, [(Value::from(0x10294), Value::from("sink"))], "{patterns}: {doc}");
    }
}

/// On i386, where no reachable bodies decide owners, the calls past
/// `xstrtoimax`'s unread switch at `0x4614` are its own.
#[test]
fn calls_past_an_unread_switch_belong_to_the_sized_symbol() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../kuna-analysis/tests/fixtures/i386_pie_nl");
    let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args(["xrefs", path.to_str().unwrap(), "--to", "__divdi3", "--kind", "call", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    let rows: Vec<_> = doc["xrefs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["from_address"].as_u64().unwrap(), row["from_function"]["name"].clone()))
        .collect();
    let owner = Value::from("xstrtoimax");
    assert_eq!(
        rows,
        [(0x4762, owner.clone()), (0x47b7, owner.clone()), (0x4c92, owner.clone()), (0x4ce9, owner)],
        "{doc}"
    );
}

/// The rows `kuna xrefs FIXTURE ARGS... --json` answers, as (from, function name).
fn interior_rows(fixture: &str, args: &[&str]) -> Vec<(u64, Value)> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../kuna-analysis/tests/fixtures").join(fixture);
    let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args(["xrefs", path.to_str().unwrap()])
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    doc["xrefs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["from_address"].as_u64().unwrap(), row["from_function"]["name"].clone()))
        .collect()
}

/// With no mapping symbols, `dispatch`'s case is still walked as its code, but
/// the words after the case's literal are not: the case loads the second one,
/// so the gap-walk start at the first, which falls into it, was data.
#[test]
fn an_interior_walk_without_mapping_symbols_stops_at_a_loaded_word() {
    for patterns in ["on", "off"] {
        let rows = |args: &[&str]| {
            let args = [args, &["--option", "funcstart_patterns", patterns]].concat();
            interior_rows("interior_literal_arm_le32", &args)
        };
        let dispatch = Value::from("dispatch");
        assert_eq!(rows(&["--to", "0x102b8"]), [(0x10290, dispatch.clone())], "{patterns}");
        assert_eq!(rows(&["--to", "sink"]), [(0x10298, dispatch)], "{patterns}");
        assert_eq!(rows(&["--to", "decoy"]), [], "{patterns}");
    }
}

/// `disp`'s cases are walked as its code, but not the bytes past the table it
/// reads at an index: with no code decoded after the table, they are its.
#[test]
fn an_interior_start_past_an_inline_table_is_not_walked() {
    let disp = Value::from("disp");
    let rows = interior_rows("interior_table_i386", &["--to", "sink", "--kind", "call"]);
    let from_disp: Vec<_> = rows.into_iter().filter(|(_, name)| *name == disp).collect();
    assert_eq!(from_disp, [(0x804809b, disp.clone()), (0x80480bb, disp)]);
    assert_eq!(interior_rows("interior_table_i386", &["--to", "decoy"]), []);
}
