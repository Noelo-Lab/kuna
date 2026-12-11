//! (kuna `pltlocal`) A shared library's call through its own export's PLT stub
//! is built at the definition the stub's relocation binds it to (GH-1342).

use crate::common;

fn decompile_all(lib: &str, extra: &[&str]) -> String {
    let lib = common::fixture(lib);
    let mut args = vec!["decompile-all", lib.as_str()];
    args.extend_from_slice(extra);
    let (out, err, code) = common::run_kuna(&args);
    assert_eq!(code, 0, "{err}");
    out
}

/// The text of the function `name` decompiled at `addr`.
fn function<'a>(out: &'a str, name: &str, addr: &str) -> &'a str {
    let header = format!("// Function: {name} @ {addr}\n");
    let start = out.find(&header).unwrap_or_else(|| panic!("no {header:?} in\n{out}")) + header.len();
    let end = out[start..].find("// Function: ").map_or(out.len(), |e| start + e);
    &out[start..end]
}

#[test]
fn a_forwarded_register_reaches_the_definition_through_its_stub() {
    let out = decompile_all("pltlocal_aarch64.so", &[]);
    let wrapper = function(&out, "timer_wrapper", "0x10308");
    assert!(wrapper.contains("  timer_helper(a0,(unsigned long)a1,a2,a3);\n"), "{wrapper}");
    assert!(wrapper.contains("  send_helper(a0,(unsigned long)a1); // tail-call\n"), "{wrapper}");
    assert!(wrapper.starts_with("void timer_wrapper(struct_0 *a0,void *a1,unsigned int a2,unsigned int a3)\n"), "{wrapper}");
    let stub = function(&out, "timer_helper", "0x10380");
    assert!(stub.contains("(*dat_30468)(); // jump-as-call"), "{stub}");
}

#[test]
fn a_selection_of_the_caller_and_the_definition_is_enough() {
    let out = decompile_all(
        "pltlocal_aarch64.so",
        &["--functions", "timer_wrapper,timer_helper", "--option", "protoorder", "cycles"],
    );
    assert!(function(&out, "timer_wrapper", "0x10308").contains("  timer_helper(a0,(unsigned long)a1,a2,a3);\n"), "{out}");
    let reached = decompile_all("pltlocal_aarch64.so", &["--reachable-from", "timer_wrapper"]);
    assert!(reached.contains("// Function: timer_helper @ 0x10344\n"), "{reached}");
    assert!(function(&reached, "timer_wrapper", "0x10308").contains("  timer_helper(a0,(unsigned long)a1,a2,a3);\n"), "{reached}");
}

#[test]
fn an_x86_64_gcc_library_passes_its_own_export_the_argument() {
    let out = decompile_all("selfplt_x86_64.so", &[]);
    let reader = function(&out, "bump_and_read", "0x1150");
    assert!(reader.starts_with("unsigned int bump_and_read(int a0)\n"), "{reader}");
    assert!(reader.contains("  bump(a0);\n"), "{reader}");
}

#[test]
fn a_project_defines_the_export_once_and_its_stub_under_a_name_of_its_own() {
    let lib = common::fixture("selfplt_x86_64.so");
    let dir = common::scratch_file("pltlocal-project", "d");
    let (out, err, code) = common::run_kuna(&["decompile-project", &lib, "-o", dir.to_str().unwrap()]);
    assert_eq!(code, 0, "{out}\n{err}");
    let c = std::fs::read_to_string(dir.join("selfplt_x86_64.so.c")).unwrap();
    let h = std::fs::read_to_string(dir.join("selfplt_x86_64.so.h")).unwrap();
    assert!(function(&c, "bump", "0x1120").starts_with("void bump(int a0)\n"), "{c}");
    assert!(function(&c, "bump", "0x1050").starts_with("void bump_plt(KUNA_ANY_ARGS)\n"), "{c}");
    assert!(function(&c, "bump_and_read", "0x1150").contains("  bump(a0);\n"), "{c}");
    assert_eq!(h.matches("void bump(").count(), 1, "{h}");
    assert!(h.contains("void bump_plt(KUNA_ANY_ARGS);\n"), "{h}");
    assert!(!h.contains("multiple owning entries"), "{h}");
    let all = decompile_all("selfplt_x86_64.so", &[]);
    assert!(function(&all, "bump", "0x1050").starts_with("void bump("), "{all}");
    let workers = common::scratch_file("pltlocal-project-jobs", "d");
    let (out, err, code) =
        common::run_kuna(&["decompile-project", &lib, "-o", workers.to_str().unwrap(), "--jobs", "2"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let parallel = std::fs::read_to_string(workers.join("selfplt_x86_64.so.c")).unwrap();
    assert!(function(&parallel, "bump", "0x1050").starts_with("void bump_plt(KUNA_ANY_ARGS)\n"), "{parallel}");
}
