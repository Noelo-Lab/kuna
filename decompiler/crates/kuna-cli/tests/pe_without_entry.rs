//! A PE whose `AddressOfEntryPoint` is 0, as a resource-only DLL's is, states
//! no entry point. `object`'s `entry()` adds the image base to the field, which
//! names the DOS header, so the loader reads the field itself
//! (`analyzers::entry::image_entry_vma`). The fixtures are built from
//! `resonly_dll.rc` (`kuna-analysis/tests/fixtures/README.md`).
use crate::common;

const FIXTURES: [&str; 2] = ["resonly_dll_x86_64.dll", "resonly_dll_i386.dll"];

#[test]
fn a_pe_without_an_entry_point_reports_none() {
    for name in FIXTURES {
        let fixture = common::fixture(name);
        let (text, stderr, code) = common::run_kuna(&["functions", &fixture, "--summary", "--json"]);
        assert_eq!(code, 0, "{name}: {text}\n{stderr}");
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name}: {e}: {text}"));
        assert!(doc["summary"]["entry"].is_null(), "{name}: {text}");
        assert!(doc["summary"]["reachable_from_entry"].is_null(), "{name}: {text}");
    }
}

#[test]
fn a_pe_without_an_entry_point_flags_no_function_as_its_entry() {
    for name in FIXTURES {
        let fixture = common::fixture(name);
        let (text, stderr, code) = common::run_kuna(&["decompile-graph", &fixture]);
        assert_eq!(code, 0, "{name}: {text}\n{stderr}");
        assert!(!text.contains("\"isEntryPoint\": true"), "{name}: {text}");
    }
}
