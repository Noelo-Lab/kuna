//! `vftableshape`: a virtual call on an object the image ties to a recovered
//! vftable prints through it on every surface, the table is found by name, and
//! a program's own `struct vftable_t` is not taken for one.
//!
//! Fixtures: `kuna-analysis/tests/fixtures/vftabletypes_pe_x64.exe` and
//! `ownvftable_x86_64` (sources beside them). Which objects are typed is pinned
//! by `tests/stages/kuna-vftabletypes.xml` and `kuna-vftablereuse.xml`.

use crate::common;

const FIXTURE: &str = "vftabletypes_pe_x64.exe";

fn run(args: &[&str]) -> String {
    let (text, stderr, code) = common::run_kuna(args);
    assert_eq!(code, 0, "{stderr}");
    text
}

#[test]
fn a_whole_program_declares_the_slots_its_calls_agree_on() {
    let binary = common::fixture(FIXTURE);
    let all = |jobs: &str| {
        run(&["decompile-all", &binary, "--jobs", jobs, "--option", "protoorder", "off", "--option", "structdefs", "on",
            "--option", "vftableshape", "on"])
    };
    let serial = all("1");
    // A method only one table holds, and the object a function constructs.
    assert!(serial.contains("  (*a0->pVftable->slot_0x10)(a0,a1,a0->field_0x10);"), "{serial}");
    assert!(serial.contains("v2->pVftable->slot_0x18)(v2,a0,\"x\");"), "{serial}");
    assert!(serial.contains("    vftable_160002010_t *pVftable;"), "{serial}");
    assert_eq!(serial, all("4"), "a worker builds the same records");
}

#[test]
fn a_function_printed_alone_casts_the_call() {
    let binary = common::fixture(FIXTURE);
    let text = run(&["decompile", &binary, "0x1600010c0", "--option", "vftableshape", "on"]);
    assert!(text.contains("->pVftable->slot_0x18)(v2,a0,\"x\");"), "{text}");
    let off = run(&["decompile", &binary, "0x1600010c0"]);
    assert!(!off.contains("slot_0x") && off.contains("(*v2 + 0x18))(v2,a0,\"x\");"), "{off}");
}

#[test]
fn a_header_defines_the_table_records() {
    let binary = common::fixture(FIXTURE);
    let dir = tempfile::tempdir().expect("temp dir");
    let out = dir.path().join("project");
    run(&["decompile-project", &binary, "-o", out.to_str().unwrap(), "--option", "vftableshape", "on"]);
    let header = std::fs::read_dir(&out)
        .expect("project")
        .filter_map(|e| Some(e.ok()?.path()))
        .find(|p| p.extension().is_some_and(|x| x == "h"))
        .map(|p| std::fs::read_to_string(p).expect("header"))
        .expect("a header");
    assert!(header.contains("struct vftable_160002010_t {"), "{header}");
    assert!(header.contains("struct vftable_t {"), "{header}");
}

#[test]
fn a_program_s_own_vftable_t_is_an_ordinary_structure() {
    let binary = common::fixture("ownvftable_x86_64");
    for option in ["off", "on"] {
        let text = run(&["decompile", &binary, "take", "--option", "vftableshape", option]);
        assert!(text.contains("use_table(a0->field_0x0,4)") && !text.contains("pVftable"), "{text}");
    }
}

#[test]
fn a_table_is_found_by_name() {
    let binary = common::fixture(FIXTURE);
    let text = run(&["xrefs", &binary, "--to", "vftable_160002010", "--option", "listing", "on", "--option", "vftableshape", "on"]);
    assert!(text.contains("# 1 references to vftable_160002010") || text.contains("# 1 reference to vftable_160002010"), "{text}");
    assert!(text.contains("LEA RAX,[0x160002010]"), "{text}");
}
