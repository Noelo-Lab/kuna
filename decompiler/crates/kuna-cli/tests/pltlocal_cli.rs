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
    assert!(stub.contains("  timer_helper(a0,a1,a2,a3); // tail-call\n"), "{stub}");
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

/// The name a function's C declares: the identifier before the first `(` of its first line.
fn declared_name(text: &str) -> &str {
    let head = text.lines().next().expect("a declaration line");
    let head = head.split('(').next().expect("a parameter list");
    head.rsplit([' ', '*']).next().expect("a name")
}

/// The stub of `lib` at `stub` is a tail call to its export at `export`, which keeps its body.
/// The stub's C declares a name of its own, so its call to the export does not read as a call
/// to itself; its `// Function:` header keeps the loader's name.
fn assert_stub_is_a_tail_call(lib: &str, stub: &str, export: &str) {
    let out = decompile_all(lib, &[]);
    let export = function(&out, "export_it", export);
    assert!(export.contains("printf(\"exported %d\\n\""), "{lib}: {export}");
    let stub = function(&out, "export_it", stub);
    assert!(!stub.contains("printf"), "{lib}: {stub}");
    assert!(stub.contains("\n  return export_it(a0); // tail-call\n"), "{lib}: {stub}");
    assert_eq!(declared_name(export), "export_it", "{lib}: {export}");
    assert_eq!(declared_name(stub), "export_it_plt", "{lib}: {stub}");
}

#[test]
fn a_plt_stub_bound_at_load_is_a_tail_call_to_its_export_not_a_copy_of_its_body() {
    assert_stub_is_a_tail_call("pltstub_bindnow_x86_64.so", "0x1430", "0x13d0");
}

#[test]
fn a_cet_plt_sec_stub_bound_at_load_is_a_tail_call_to_its_export() {
    assert_stub_is_a_tail_call("pltstub_ibt_x86_64.so", "0x1550", "0x14b0");
}

#[test]
fn an_aarch64_plt_stub_bound_at_load_is_a_tail_call_to_its_export() {
    assert_stub_is_a_tail_call("pltstub_bindnow_aarch64.so", "0x10490", "0x1041c");
}

/// GNU ld puts `.plt.sec` ahead of `.text`, so the callee-first run reaches the stub first. It is
/// decompiled again once the export is filed, and its tail call then needs no warning.
#[test]
fn a_bound_stub_planned_before_its_export_is_decompiled_again_with_its_statement() {
    let out = decompile_all("pltstub_bfd_x86_64.so", &[]);
    assert!(function(&out, "export_it", "0x660").contains("\"exported %d\\n\""), "{out}");
    let stub = function(&out, "export_it", "0x580");
    assert!(stub.contains("\n  return export_it(a0); // tail-call\n"), "{stub}");
    assert_eq!(declared_name(stub), "export_it_plt", "{stub}");
}

/// The export hands back an x0:x1 pair its statement does not state. A stub that returns
/// nothing does not hand it back, so its tail call either returns the value or says so.
#[test]
fn a_bound_stub_that_drops_its_exports_return_says_its_arguments_are_unknown() {
    let out = decompile_all("pltstub_pair_aarch64.so", &[]);
    assert!(function(&out, "mkpair", "0x660").contains("puts(\"pair\")"), "{out}");
    let stub = function(&out, "mkpair", "0x540");
    let call = stub.lines().find(|line| line.contains("mkpair(")).unwrap_or_else(|| panic!("{stub}"));
    assert!(call.contains("// tail-call") && !stub.contains("puts"), "{stub}");
    assert!(
        call.contains("return mkpair(") || call.contains("gottailcall: arguments of this tail call are unknown"),
        "{stub}"
    );
}

/// `big` supersedes the structure `get_ab` minted, so the `structsynth` sweep forgets
/// `get_ab`'s statement and decompiles both again. The stub, ahead of `get_ab` in `.plt.sec`,
/// is redone after it and still returns what it forwards.
#[test]
fn a_bound_stub_the_struct_sweep_redoes_keeps_its_exports_return() {
    let out = decompile_all("pltstub_sweep_x86_64.so", &[]);
    assert!(function(&out, "big", "0x600").contains("long big(struct_"), "{out}");
    let stub = function(&out, "get_ab", "0x4f0");
    assert_eq!(declared_name(&stub), "get_ab_plt", "{stub}");
    assert!(stub.contains("\n  return get_ab(a0); // tail-call\n"), "{stub}");
}

/// `kuna decompile` prints one function through `decomp_dbg`, and the stub takes its own name
/// there too.
#[test]
fn a_bound_stub_decompiled_alone_is_named_apart_from_its_export() {
    let lib = common::fixture("pltstub_bindnow_x86_64.so");
    let (stub, err, code) = common::run_kuna(&["decompile", &lib, "0x1430"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(declared_name(&stub), "export_it_plt", "{stub}");
    assert!(stub.contains("\n  return export_it(a0); // tail-call") && !stub.contains("printf"), "{stub}");
}

#[test]
fn a_caller_that_tail_calls_a_bound_stub_keeps_its_tail_call() {
    let out = decompile_all("pltstub_ibt_x86_64.so", &[]);
    let tail = function(&out, "tail_it", "0x1500");
    assert!(tail.contains("\n  return export_it(a0 + 5); // tail-call\n"), "{tail}");
}

/// The slot of `-z lazy` is writable and leads to the lazy resolver until the first call binds
/// it, so recovery reads no table from it; the stub is still a tail call to the export its
/// relocation names, not `unsigned int export_it_plt(void)` jumping through `dat_35e8`.
#[test]
fn a_lazily_bound_plt_stub_is_a_tail_call_to_its_export() {
    assert_stub_is_a_tail_call("pltstub_lazy_x86_64.so", "0x14c0", "0x1460");
}

/// AArch64's `-z lazy` stub loads its writable slot into x17 and jumps through it: a tail call to
/// the export the slot's relocation names. The stub reads the slot as a global, so the call's
/// return stays in a local before the stub hands it back.
#[test]
fn an_aarch64_lazily_bound_plt_stub_is_a_tail_call_to_its_export() {
    let out = decompile_all("pltstub_lazy_aarch64.so", &[]);
    let export = function(&out, "export_it", "0x10454");
    assert!(export.contains("printf(\"exported %d\\n\""), "{export}");
    let stub = function(&out, "export_it", "0x104d0");
    assert!(stub.starts_with("int export_it_plt(unsigned int a0)\n"), "{stub}");
    assert!(stub.contains(" = export_it(a0); // tail-call\n") && !stub.contains("printf"), "{stub}");
}

/// `-fno-plt` calls printf with `ldr x8,[x8,#slot]; blr x8`, so x8, AArch64's indirect-result
/// register, holds printf's own address at the call. printf's prototype returns in a register:
/// it has no result buffer, and x8 is no argument.
#[test]
fn an_aarch64_call_through_a_got_slot_does_not_pass_its_own_target() {
    let out = decompile_all("pltstub_noplt_aarch64.so", &[]);
    let export = function(&out, "export_it", "0x1041c");
    let line = export.lines().map(str::trim).find(|l| l.starts_with("printf(")).unwrap_or_else(|| panic!("{export}"));
    let args = line.strip_prefix("printf(\"exported %d\\n\",").unwrap_or_else(|| panic!("{export}"));
    assert!(args.ends_with("a0);") && !args.contains(','), "{export}");
}

/// The stub's call to `export`, whose arguments nothing proves: its line names the export, says
/// the arguments are unknown, and the text holds neither the export's body nor `unproven`.
fn assert_stub_says_arguments_are_unknown(stub: &str, export: &str, unproven: &[&str]) {
    let call = stub
        .lines()
        .find(|line| line.contains(&format!("{export}(")) && line.contains("tail-call"))
        .unwrap_or_else(|| panic!("a call to {export}: {stub}"));
    assert!(
        call.contains("// tail-call") && call.contains("gottailcall: arguments of this tail call are unknown"),
        "{call}\n{stub}"
    );
    assert!(!stub.contains("printf") && !stub.contains("exported") && !stub.contains("stacked"), "{stub}");
    for argument in unproven {
        assert!(!stub.contains(argument), "an argument nobody recovered, {argument}: {stub}");
    }
}

#[test]
fn a_bound_stub_whose_arguments_nothing_proves_names_its_export_and_says_so() {
    let out = decompile_all("pltstub_bindnow_x86_64.so", &["--option", "passthrough", "off"]);
    let stub = function(&out, "export_it", "0x1430");
    assert_stub_says_arguments_are_unknown(stub, "export_it", &["a0"]);
}

/// DWARF declares the export, so its prototype accounts for the stub's call. An `--assert
/// prototype` on the export's address alone would not: the stub would hand back no return.
#[test]
fn a_bound_stub_of_an_export_whose_prototype_is_declared_passes_its_arguments() {
    let out = decompile_all("pltstub_bindnow_dwarf_x86_64.so", &[]);
    assert!(function(&out, "export_it", "0x13d0").starts_with("int export_it(int x)\n"), "{out}");
    let stub = function(&out, "export_it", "0x1430");
    let call = stub.lines().find(|line| line.contains("export_it(")).unwrap_or_else(|| panic!("{stub}"));
    assert!(call.contains("return export_it(") && call.contains("// tail-call"), "{stub}");
    assert!(!stub.contains("arguments of this tail call are unknown") && !stub.contains("printf"), "{stub}");
}

#[test]
fn a_bound_stub_of_an_export_recovered_as_taking_nothing_says_its_arguments_are_unknown() {
    let out = decompile_all("pltstub_void_x86_64.so", &[]);
    assert!(function(&out, "tick", "0x13b0").starts_with("void tick(void)\n"), "{out}");
    let stub = function(&out, "tick", "0x13f0");
    assert_stub_says_arguments_are_unknown(stub, "tick", &[]);
    assert!(!stub.contains("ticks"), "{stub}");
}

#[test]
fn a_bound_stub_of_an_export_with_a_stack_argument_says_its_arguments_are_unknown() {
    let out = decompile_all("pltstub_stack_x86_64.so", &[]);
    let stub = function(&out, "export_stack", "0x1470");
    assert_stub_says_arguments_are_unknown(stub, "export_stack", &["a6"]);
    assert_eq!(declared_name(stub), "export_stack_plt", "{stub}");
    assert!(function(&out, "export_stack", "0x13d0").contains("stacked %d"), "{out}");
}

#[test]
fn a_real_jump_table_of_one_entry_stays_a_table() {
    let out = decompile_all("jumptable_one_x86_64", &[]);
    let text = function(&out, "one_entry", "0x100113b");
    assert!(text.contains("switch(") && text.contains("case 0x100114f:") && !text.contains("tail-call"), "{text}");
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
    assert!(function(&c, "bump", "0x1050").starts_with("void bump_plt(int a0)\n"), "{c}");
    assert!(function(&c, "bump_and_read", "0x1150").contains("  bump(a0);\n"), "{c}");
    assert_eq!(h.matches("void bump(").count(), 1, "{h}");
    assert!(h.contains("void bump_plt(int a0);\n"), "{h}");
    assert!(!h.contains("multiple owning entries"), "{h}");
    let all = decompile_all("selfplt_x86_64.so", &[]);
    assert!(function(&all, "bump", "0x1050").starts_with("void bump_plt("), "{all}");
    let workers = common::scratch_file("pltlocal-project-jobs", "d");
    let (out, err, code) =
        common::run_kuna(&["decompile-project", &lib, "-o", workers.to_str().unwrap(), "--jobs", "2"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let parallel = std::fs::read_to_string(workers.join("selfplt_x86_64.so.c")).unwrap();
    assert!(function(&parallel, "bump", "0x1050").starts_with("void bump_plt(int a0)\n"), "{parallel}");
}
