//! Freestanding homebrew modules; only regeneration needs a cross compiler.
use crate::common;
use kuna_analysis::{analyzers::entry::scan_eh_frame_starts, loader::nso::normalize};
use object::{Object, ObjectSymbol};
use serde_json::Value;

const BASE: u64 = 0x7100000000;
const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/nso");

fn address(module: &str, symbol: &str) -> u64 {
    let map: Value = serde_json::from_str(include_str!("fixtures/nso/symbols.json")).unwrap();
    BASE + map[module][symbol].as_u64().unwrap()
}

fn cli(module: &str, command: &str, args: &[&str]) -> Value {
    let path = format!("{ROOT}/{module}.nso");
    let mut argv = vec![command, &path, "--json"];
    argv.extend_from_slice(args);
    let (out, err, rc) = common::run_kuna(&argv);
    assert_eq!(rc, 0, "{argv:?}: {err}\n{out}");
    serde_json::from_str(&out).unwrap()
}

fn code(module: &str, entry: u64) -> String {
    let doc = cli(module, "decompile", &[&format!("{entry:#x}"), "--addr"]);
    let function = &doc["functions"][0];
    assert!(function["error"].is_null(), "{doc}");
    function["code"].as_str().unwrap().to_owned()
}

#[test]
fn startup_and_hidden_branch_target_are_distinct_unseeded_entries() {
    for module in ["minimal", "segments", "compressed"] {
        let source = if module == "compressed" { "segments" } else { module };
        let entries = cli(module, "functions", &[]);
        for addr in [BASE, address(source, "nnMain")] {
            assert!(
                entries["functions"].as_array().unwrap().iter().any(|f| f["address"] == addr),
                "{module}: missing {addr:#x}: {entries}"
            );
        }
    }
}

#[test]
fn minimal_entry_branches_into_compiled_arithmetic() {
    let main = address("minimal", "nnMain");
    let start = cli("minimal", "read", &["0x7100000000", "--bytes", "4"]);
    let branch = 0x14000000u32 | ((main - BASE) / 4) as u32;
    assert_eq!(start["hex"], format!("{:08x}", branch.swap_bytes()));
    let body = code("minimal", main);
    assert!(
        body.contains("if (") && body.contains(&format!("sub_{:x}", address("minimal", "adjust"))),
        "{body}"
    );
    let leaf = code("minimal", address("minimal", "adjust"));
    assert!(
        leaf.contains("return ") && (leaf.contains("+ 0xb") || leaf.contains("+ 11")),
        "{leaf}"
    );
}

#[test]
fn segment_addresses_bss_and_relocated_pointer_match_the_linker() {
    for (name, hex) in [
        ("table", "0300000005000000070000000b000000".to_owned()),
        ("seed", "78563412".to_owned()),
        (
            "current",
            format!("{:016x}", address("segments", "seed").swap_bytes()),
        ),
        ("totals", "00".repeat(128)),
    ] {
        let addr = format!("{:#x}", address("segments", name));
        let bytes = (hex.len() / 2).to_string();
        for module in ["segments", "packed"] {
            let doc = cli(module, "read", &[&addr, "--bytes", &bytes]);
            assert_eq!(doc["hex"], hex, "{module} {name}: {doc}");
        }
    }
}

#[test]
fn compressed_image_matches_raw_and_authenticates_each_segment() {
    let bytes = include_bytes!("fixtures/nso/compressed.nso");
    let raw = include_bytes!("fixtures/nso/segments.nso");
    assert_eq!(
        normalize(bytes.to_vec()).unwrap(),
        normalize(raw.to_vec()).unwrap()
    );
    for i in 0..3 {
        let mut corrupt = bytes.to_vec();
        corrupt[0xa0 + i * 32] ^= 1;
        let err = normalize(corrupt).unwrap_err();
        assert!(err.to_string().contains("SHA-256"), "{err}");
    }
    let entry = address("segments", "nnMain");
    assert_eq!(code("compressed", entry), code("segments", entry));
}

#[test]
fn dynamic_export_and_external_veneer_retain_cpp_names() {
    let doc = cli("dynamic", "functions", &[]);
    let functions = doc["functions"].as_array().unwrap();
    let twice = address("dynamic", "_ZN2nn7fixture5twiceEj");
    for (name, entry) in [
        ("nnMain", address("dynamic", "nnMain")),
        ("nn::fixture::twice", twice),
    ] {
        assert!(
            functions
                .iter()
                .any(|f| f["address"] == entry && f["name"].as_str().unwrap().contains(name)),
            "{doc}"
        );
    }
    let body = code("dynamic", twice);
    assert!(body.contains("transform("), "{body}");
}

#[test]
fn unwind_recovers_unreferenced_leaf_without_a_symbol() {
    let bytes = normalize(include_bytes!("fixtures/nso/unwind.nso").to_vec()).unwrap();
    let elf = object::File::parse(bytes.as_slice()).unwrap();
    let leaf = address("unwind", "isolated");
    assert!(!elf
        .symbols()
        .chain(elf.dynamic_symbols())
        .any(|s| s.address() == leaf));
    let starts = scan_eh_frame_starts(&elf);
    assert!(starts.contains(&leaf), "{starts:x?}");
    let doc = cli("unwind", "functions", &[]);
    assert!(
        doc["functions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["address"] == leaf),
        "{doc}"
    );
}

#[test]
fn horizon_wrappers_have_names_and_prototypes() {
    for (symbol, name) in [("heap", "svcSetHeapSize"), ("event", "svcCreateEvent"), ("query", "svcQueryMemory")] {
        let body = code("services", address("services", symbol));
        assert!(body.contains(&format!("unsigned int {name}(")), "{body}");
    }
}

#[test]
fn service_wrappers_keep_register_holes_and_secondary_results() {
    let heap = code("services", address("services", "heap"));
    assert!(
        heap.contains("svcSetHeapSize(")
            && heap.contains("CallSupervisor(1,size)")
            && heap.contains("*out ="),
        "{heap}"
    );
    let query = code("services", address("services", "query"));
    assert!(
        query.contains("CallSupervisor(6,info,addr)") && query.contains("*page ="),
        "{query}"
    );
    let event = code("services", address("services", "event"));
    assert_eq!(event.matches("CallSupervisor(").count(), 1, "{event}");
    for (pointer, index) in [("server", 1), ("client", 2)] {
        assert!(
            event
                .lines()
                .any(|line| line.contains(&format!("*{pointer} ="))
                    && line.contains("svc_result(")
                    && line.contains(&format!(",{index})"))),
            "{event}"
        );
    }
}

