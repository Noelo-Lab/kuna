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
    // `timer_helper` is recovered `void`, which proves no return, so its own stub is unproven.
    assert_eq!(
        unproven(&out, "timer_helper", "0x10380"),
        "its export's recovered `void` return is not proven",
        "{out}"
    );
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

/// On AArch64 the load-time format resolver does not run by default, so `export_it`'s `printf`
/// call is open: `printf` may read the registers past `w1`, which `export_it` hands it unwritten,
/// so nothing proves `export_it` takes only `w0`, and its stub is unproven. Under `formatstring
/// full` the resolver closes the call (`printf("exported %d\n", x)` takes `x0` and `w1`), and the
/// stub is a tail call to its export.
#[test]
fn an_aarch64_plt_stub_bound_at_load_is_a_tail_call_once_its_exports_format_is_read() {
    let out = decompile_all("pltstub_bindnow_aarch64.so", &[]);
    assert_eq!(
        unproven(&out, "export_it", "0x10490"),
        "its export's recovered parameter list is not proven complete",
        "{out}"
    );
    let out = decompile_all("pltstub_bindnow_aarch64.so", &["--option", "formatstring", "full"]);
    assert!(function(&out, "export_it", "0x1041c").contains("printf(\"exported %d\\n\""), "{out}");
    let stub = function(&out, "export_it", "0x10490");
    assert!(!stub.contains("printf"), "{stub}");
    assert!(stub.contains("\n  return export_it(a0); // tail-call\n"), "{stub}");
    assert_eq!(declared_name(stub), "export_it_plt", "{stub}");
}

/// GNU ld puts `.plt.sec` ahead of `.text`. The stub is decompiled after its export all the same,
/// so its tail call needs no warning.
#[test]
fn a_bound_stub_ahead_of_its_export_takes_its_statement() {
    let out = decompile_all("pltstub_bfd_x86_64.so", &[]);
    assert!(function(&out, "export_it", "0x660").contains("\"exported %d\\n\""), "{out}");
    let stub = function(&out, "export_it", "0x580");
    assert!(stub.contains("\n  return export_it(a0); // tail-call\n"), "{stub}");
    assert_eq!(declared_name(stub), "export_it_plt", "{stub}");
}

/// Why the PLT stub `name` at `addr` does not take its export's whole prototype: the end of the
/// warning at its tail call, which the stub's C still names the export by.
fn unproven<'a>(out: &'a str, name: &str, addr: &str) -> &'a str {
    let stub = function(out, name, addr);
    assert_eq!(declared_name(stub), format!("{name}_plt"), "{stub}");
    let line = stub.lines().find(|line| line.contains("// tail-call")).unwrap_or_else(|| panic!("no tail call in\n{stub}"));
    assert!(line.contains(&format!("{name}(")), "{stub}");
    let warning = "gottailcall: unproven tail call: ";
    line.split_once(warning).unwrap_or_else(|| panic!("no {warning:?} in\n{stub}")).1
}

/// The export hands back an x0:x1 pair, and nothing proves its recovered parameter list
/// complete: the stub's tail call says so.
#[test]
fn a_bound_stub_of_an_export_that_returns_a_register_pair_is_unproven() {
    let out = decompile_all("pltstub_pair_aarch64.so", &[]);
    assert!(function(&out, "mkpair", "0x660").contains("puts(\"pair\")"), "{out}");
    assert_eq!(
        unproven(&out, "mkpair", "0x540"),
        "its export's recovered parameter list is not proven complete",
        "{out}"
    );
}

/// `big` supersedes the structure `get_ab` minted, so the `structsynth` sweep forgets
/// `get_ab`'s statement and decompiles both again. The stub, ahead of `get_ab` in `.plt.sec`,
/// is decompiled after the sweep and returns what it forwards. Its prototype names the structure
/// too, but the sweep neither redoes it nor charges its lines: in mpfr, stubs used up the lines the
/// callee of `mpfr_set_flt` needed, and `mpfr_set_flt` lost two arguments and its return.
#[test]
fn the_struct_sweep_leaves_a_bound_stub_out_and_its_exports_return_stays() {
    let traced = std::process::Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args(["decompile-all", &common::fixture("pltstub_sweep_x86_64.so")])
        .env("KUNA_CALLEEVOTE_TRACE", "1")
        .output()
        .expect("spawn kuna");
    let trace = String::from_utf8_lossy(&traced.stderr).into_owned();
    assert!(trace.contains("[structsweep] 1 superseded, 2 functions name one, 2 redone, 8 lines\n"), "{trace}");
    let out = String::from_utf8_lossy(&traced.stdout).into_owned();
    assert!(function(&out, "big", "0x600").contains("long big(struct_"), "{out}");
    let stub = function(&out, "get_ab", "0x4f0");
    assert_eq!(declared_name(&stub), "get_ab_plt", "{stub}");
    assert!(stub.contains("\n  return get_ab(a0); // tail-call\n"), "{stub}");
}

/// `say`'s first decompile recovers it `void`, which leaves its stub unproven, ahead of it in `.plt.sec`.
/// A caller reads its result, so the run decompiles it again returning `fputs`'s `int`
/// (`voidret`). The stubs are decompiled after the last round, so each states exactly what its
/// export's last decompile does. `return_hint_caller`'s `alloc_node` and `alloc_sub` are redone the same
/// way, but each hands the registers past its list, unwritten, to `get_mem`, an import no table
/// states, so nothing proves their lists complete and their stubs are unproven.
#[test]
fn a_bound_stub_takes_the_prototype_its_exports_last_decompile_states() {
    for lib in ["libctypes_streams_so_x86_64.so", "libctypes_streams_collide_so_x86_64.so"] {
        let out = decompile_all(lib, &[]);
        let stub = function(&out, "say", "0x10f0");
        assert!(stub.starts_with("int say_plt(char *a0)\n"), "{lib}: {stub}");
        assert!(stub.contains("\n  return say(a0); // tail-call\n"), "{lib}: {stub}");
    }
    let out = decompile_all("return_hint_caller_x86_64.so", &[]);
    for (name, stub, export, head) in [
        ("alloc_node", "0x1060", "0x10b0", "struct_0 * alloc_node(unsigned int a0,unsigned long a1)"),
        ("alloc_sub", "0x10a0", "0x10e0", "struct_1 * alloc_sub(unsigned long a0,int a1,int a2)"),
    ] {
        assert!(function(&out, name, export).starts_with(&format!("{head}\n")), "{out}");
        assert_eq!(
            unproven(&out, name, stub),
            "its export's recovered parameter list is not proven complete",
            "{out}"
        );
    }
}

/// `kuna decompile` prints one function through `decomp_dbg`, and the stub takes its own name
/// there too.
#[test]
fn a_bound_stub_decompiled_alone_is_named_apart_from_its_export() {
    let lib = common::fixture("pltstub_ibt_x86_64.so");
    let (stub, err, code) = common::run_kuna(&["decompile", &lib, "0x1550"]);
    assert_eq!(code, 0, "{err}");
    assert!(stub.starts_with("int export_it_plt(int a0)\n"), "{stub}");
    assert!(stub.contains("\n  return export_it(a0); // tail-call") && !stub.contains("printf"), "{stub}");
}

/// The stub takes its export's prototype as its own, so it prints the same signature alone, in a
/// selection and in the whole run. Recovered by itself, a stub no caller reads came out
/// `void export_it_plt(unsigned int a0)` with `export_it(a0); // tail-call`, dropping the `int`
/// the export returns: its return value comes straight from the call. Alone or in a selection the
/// export is stated by the export's own decompile on that surface, which installs the format sites
/// the loader parked for it (`printf("exported %d\n",a0)` types `a0` `int`).
#[test]
fn a_bound_stub_takes_its_exports_prototype_on_every_path() {
    let lib = common::fixture("pltstub_bindnow_x86_64.so");
    let signature = "int export_it_plt(int a0)\n";
    let call = "\n  return export_it(a0); // tail-call\n";
    let (alone, err, code) = common::run_kuna(&["decompile", &lib, "0x1430"]);
    assert_eq!(code, 0, "{err}");
    assert!(alone.starts_with(signature) && alone.contains(call), "{alone}");
    for extra in [&["--addr", "0x1430"][..], &[]] {
        let out = decompile_all("pltstub_bindnow_x86_64.so", extra);
        let stub = function(&out, "export_it", "0x1430");
        assert!(stub.starts_with(signature) && stub.contains(call), "{extra:?}: {out}");
    }
}

/// An `--assert prototype` on the export states its prototype as a declaration does, and the
/// stub takes it whole. It printed `void export_it_plt(int a0)` with `export_it(a0);`, though the
/// assertion says the export returns `int`.
#[test]
fn a_bound_stub_of_an_asserted_export_takes_its_prototype() {
    let lib = common::fixture("pltstub_bindnow_x86_64.so");
    let assertion = "prototype 0x13d0 int export_it(int x)";
    let signature = "int export_it_plt(int a0)\n";
    let call = "\n  return export_it(a0); // tail-call\n";
    let (alone, err, code) = common::run_kuna(&["decompile", &lib, "0x1430", "--assert", assertion]);
    assert_eq!(code, 0, "{err}");
    assert!(alone.starts_with(signature) && alone.contains(call), "{alone}");
    let out = decompile_all("pltstub_bindnow_x86_64.so", &["--assert", assertion]);
    let stub = function(&out, "export_it", "0x1430");
    assert!(stub.starts_with(signature) && stub.contains(call), "{out}");
}

/// The prototype `kuna decompile` prints for the function at `addr` of `lib`, on the text path or,
/// with `json`, the path a server's `function` request takes before `analyze`.
fn alone(lib: &str, addr: &str, json: bool) -> String {
    alone_with(lib, addr, json, &[])
}

/// [`alone`] with `extra` arguments.
fn alone_with(lib: &str, addr: &str, json: bool, extra: &[&str]) -> String {
    let mut args = vec!["decompile", lib, addr];
    if json {
        args.push("--json");
    }
    args.extend_from_slice(extra);
    let (out, err, code) = common::run_kuna(&args);
    assert_eq!(code, 0, "{addr} {json}: {out}\n{err}");
    let code = if json {
        let doc: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
        doc["functions"][0]["code"].as_str().unwrap_or_else(|| panic!("{out}")).to_owned()
    } else {
        out
    };
    code.lines().next().unwrap_or_else(|| panic!("{addr} {json}: no C")).to_owned()
}

/// Decompiled alone, a stub prints what its export prints decompiled alone, on the text path and on
/// the path a server's `function` request takes before `analyze`. `count` jumps to `length@plt`,
/// a stub met inside `count`'s own decompile, which takes it as a call to `length` there as it
/// does by itself, and only `length`'s contract, stated before `count`'s pipeline runs, gives
/// `count` its argument and its result. The stub's export was stated by a bounded nested decompile
/// that states none of its own callees, which recovered `count` `void`, so `count_plt` was unproven
/// while `count` printed `int count(long *a0)`.
#[test]
fn a_bound_stub_decompiled_alone_prints_what_its_export_prints_alone() {
    let lib = common::fixture("pltstub_alone_x86_64.so");
    for json in [false, true] {
        for (export, stub, signature) in
            [("0x13d0", "0x1410", "int count(long *a0)"), ("0x13b0", "0x1400", "int length(long *a0)")]
        {
            assert_eq!(alone(&lib, export, json), signature, "{json}");
            assert_eq!(alone(&lib, stub, json), signature.replacen('(', "_plt(", 1), "{json}");
        }
    }
}

/// A stated list is the export's whole one only where its body takes nothing past it, in either
/// register file: `mix` uses its `int` and hands its `double`, unread, in `XMM0` to `ext_scale`, an
/// import no table states, so its recovered `(int)` is no proof, and its stub printed `int
/// mix_plt(int a0)` before the export's walk was asked of the registers past the list.
#[test]
fn a_bound_stub_of_an_export_that_hands_a_register_past_its_list_on_is_unproven() {
    let out = decompile_all("pltstub_handed_x86_64.so", &[]);
    assert!(function(&out, "mix", "0x1380").starts_with("int mix(int a0)\n"), "{out}");
    assert_eq!(
        unproven(&out, "mix", "0x13d0"),
        "its export's recovered parameter list is not proven complete",
        "{out}"
    );
}

/// GCC keeps an argument in a call-clobbered register across a call to a local function whose
/// clobbers it knows (`-fipa-ra`), while the entry walk ends each path at a call. `fb` reads its
/// `double` in XMM0 after `barrier` returns, and its stub printed `double fb_plt(unsigned long a0)`;
/// it is now unproven, and so is `fd`'s, which reads `c` in RDX after it. `fx` and `fz` call `helper`,
/// which leaves registers alone, but read nothing past their lists after it, so their stubs print.
#[test]
fn a_bound_stub_of_an_export_that_reads_a_register_after_a_call_is_unproven() {
    let out = decompile_all("pltstub_ipra_x86_64.so", &[]);
    for (name, stub) in [("fb", "0x480"), ("fd", "0x470")] {
        assert_eq!(
            unproven(&out, name, stub),
            "its export's recovered parameter list is not proven complete",
            "{out}"
        );
    }
    assert!(function(&out, "fz", "0x490").starts_with("long fz_plt(long a0,long a1,long a2)\n"), "{out}");
    assert!(function(&out, "fx", "0x4a0").starts_with("double fx_plt(double a0,long a1)\n"), "{out}");
}

/// GCC keeps an argument in a call-clobbered register across a call to a local function whose
/// clobbers it knows, and then hands it on, unread, so the walk follows the register past every call
/// that returns. `l1` and `l3` keep `x` across the call and jump to `use@plt`, `l2` jumps to the local
/// `suse`, `l4` calls `use@plt`, and `sy` hands `b` to the kernel. Each stub printed a list without
/// it (`long l3_plt(unsigned long a0)`), and each is unproven now, on x86-64 and on AArch64; `use`'s
/// own stub, which takes only `x`, prints.
#[test]
fn a_bound_stub_of_an_export_that_hands_a_register_on_after_a_call_is_unproven() {
    for (lib, stubs, used) in [
        ("pltstub_later_x86_64.so", [("l1", "0x480"), ("l2", "0x460"), ("l3", "0x470"), ("l4", "0x450"), ("sy", "0x490")], "0x440"),
        ("pltstub_later_aarch64.so", [("l1", "0x450"), ("l2", "0x430"), ("l3", "0x440"), ("l4", "0x420"), ("sy", "0x460")], "0x410"),
    ] {
        let out = decompile_all(lib, &[]);
        for (name, stub) in stubs {
            assert_eq!(
                unproven(&out, name, stub),
                "its export's recovered parameter list is not proven complete",
                "{lib}: {out}"
            );
        }
        assert!(function(&out, "use", used).starts_with("long use_plt(double a0)\n"), "{lib}: {out}");
    }
}

/// A sibling call hands the stack on as it came in: `fs` jumps to `g@plt`, and `g` reads `s` from the
/// stack, which `fs`'s own body never reads. `fs`'s stub printed `long fs_plt(unsigned long a0)`; it is
/// now unproven, as nothing proves `g` reads no stack argument.
#[test]
fn a_bound_stub_of_an_export_that_hands_its_stack_on_by_a_tail_call_is_unproven() {
    let out = decompile_all("pltstub_sibstack_x86_64.so", &[]);
    assert_eq!(
        unproven(&out, "fs", "0x340"),
        "its export's recovered parameter list is not proven complete",
        "{out}"
    );
}

/// Under `formatstring full` the stub's export is decompiled with the format loop wherever it is
/// decompiled: `show`'s `printf` format is found only in its own drive's constants, which make its
/// argument the `%s` string. Its stub decompiled alone states `show` through a nested decompile,
/// which ran the load-time resolver's sites but not the loop and printed `int show_plt(unsigned
/// long a0)` while `show` printed `int show(char *a0)`. In the whole run `call_show` takes the
/// same `char *`.
#[test]
fn a_bound_stub_takes_what_the_format_loop_finds_in_its_export() {
    let lib = common::fixture("pltstub_fmtloop_x86_64.so");
    let full = ["--option", "formatstring", "full"];
    for json in [false, true] {
        assert_eq!(alone_with(&lib, "0x1540", json, &full), "int show(char *a0)", "{json}");
        assert_eq!(alone_with(&lib, "0x15d0", json, &full), "int show_plt(char *a0)", "{json}");
    }
    let out = decompile_all("pltstub_fmtloop_x86_64.so", &full);
    assert!(function(&out, "show", "0x15d0").starts_with("int show_plt(char *a0)\n"), "{out}");
    assert!(function(&out, "call_show", "0x1590").starts_with("int call_show(char *a0)\n"), "{out}");
    // The load-time resolver alone finds no format here, so `show`'s `printf` call stays open:
    // `printf` may read the registers `show` hands it unwritten, and its stub is unproven.
    let stat = ["--option", "formatstring", "static"];
    assert_eq!(alone_with(&lib, "0x1540", false, &stat), "int show(unsigned long a0)");
    let out = decompile_all("pltstub_fmtloop_x86_64.so", &stat);
    assert_eq!(
        unproven(&out, "show", "0x15d0"),
        "its export's recovered parameter list is not proven complete",
        "{out}"
    );
}

/// `bump`'s decompile by itself recovers it `void`, as the whole run does, and a recovered `void`
/// proves no return: the stub's tail call says so alone, as it does in `decompile-all` and in a
/// project.
#[test]
fn a_bound_stub_decompiled_alone_whose_export_is_recovered_void_is_unproven() {
    let lib = common::fixture("selfplt_x86_64.so");
    let (stub, err, code) = common::run_kuna(&["decompile", &lib, "0x1050"]);
    assert_eq!(code, 0, "{stub}\n{err}");
    let why = "gottailcall: unproven tail call: its export's recovered `void` return is not proven";
    assert!(stub.starts_with("void bump_plt(int a0)\n"), "{stub}");
    assert!(stub.lines().any(|line| line.starts_with("  bump(a0); // tail-call") && line.ends_with(why)), "{stub}");
}

/// `answer` (`push %rbp; mov %rsp,%rbp; mov $7,%eax; pop %rbp; ret`) calls nothing and reads no
/// register or stack slot its convention passes an argument in (`%rbp` is not one), so its empty
/// list is its whole list, and its stub takes it, with the export's whole statement, in the whole
/// run and alone. `ask` takes nothing too but calls
/// `answer`, and a body that calls can hand its callee a register it never reads, so its empty
/// list proves nothing and its stub is unproven. `half` reads only its floating-point argument
/// register and `first` only its stack argument: neither stub is printed taking nothing. `shut`
/// reads its argument register nowhere but in the kernel, and recovery lists nothing for it, so
/// only the entry walk's system-call check leaves its stub unproven.
#[test]
fn only_an_export_that_proves_it_takes_nothing_gives_its_stub_an_empty_list() {
    let out = decompile_all("pltstub_leaf_x86_64.so", &[]);
    let export = function(&out, "answer", "0x1500");
    let declared = export.lines().next().unwrap_or_default();
    assert!(declared.ends_with(" answer(void)"), "{out}");
    let as_stub = format!("{}\n", declared.replacen(" answer(", " answer_plt(", 1));
    let stub = function(&out, "answer", "0x15d0");
    assert!(stub.starts_with(&as_stub), "{out}");
    assert!(stub.contains("\n  return answer(); // tail-call\n"), "{out}");
    assert_eq!(
        unproven(&out, "ask", "0x15e0"),
        "its export's recovered parameter list is not proven complete",
        "{out}"
    );
    assert_eq!(
        unproven(&out, "shut", "0x1610"),
        "its export's recovered parameter list is not proven complete",
        "{out}"
    );
    assert!(function(&out, "half", "0x15f0").starts_with("double half_plt(double a0)\n"), "{out}");
    assert!(!out.contains("half_plt(void)"), "{out}");
    assert_eq!(
        unproven(&out, "first", "0x1600"),
        "its export's recovered parameter list is not proven complete",
        "{out}"
    );
    let lib = common::fixture("pltstub_leaf_x86_64.so");
    let (export, err, code) = common::run_kuna(&["decompile", &lib, "0x1500"]);
    assert_eq!(code, 0, "{export}\n{err}");
    assert!(export.starts_with(&format!("{declared}\n")), "{export}");
    let (alone, err, code) = common::run_kuna(&["decompile", &lib, "0x15d0"]);
    assert_eq!(code, 0, "{alone}\n{err}");
    assert!(alone.starts_with(&as_stub), "{alone}");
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
/// the export the slot's relocation names. As at load (`pltstub_bindnow_aarch64.so`), the
/// export's `printf` call stays open by default, so the stub is unproven; under `formatstring
/// full` it is locked to the export's stated prototype and hands the export's result straight
/// back.
#[test]
fn an_aarch64_lazily_bound_plt_stub_is_a_tail_call_once_its_exports_format_is_read() {
    let out = decompile_all("pltstub_lazy_aarch64.so", &[]);
    assert_eq!(
        unproven(&out, "export_it", "0x104d0"),
        "its export's recovered parameter list is not proven complete",
        "{out}"
    );
    let out = decompile_all("pltstub_lazy_aarch64.so", &["--option", "formatstring", "full"]);
    let export = function(&out, "export_it", "0x10454");
    assert!(export.contains("printf(\"exported %d\\n\""), "{export}");
    let stub = function(&out, "export_it", "0x104d0");
    assert_eq!(declared_name(stub), "export_it_plt", "{stub}");
    assert!(stub.contains("\n  return export_it(a0); // tail-call\n") && !stub.contains("printf"), "{stub}");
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

/// `use_big` points x8 at its stack buffer and calls the import `make_big` through its PLT stub,
/// whose body settles nothing about x8, so the callee's declared prototype decides. Declared
/// returning a 24-byte struct, which AAPCS64 returns through the buffer x8 points at, the call
/// keeps x8 as that buffer. Declared returning a `long` in x0, the callee has no buffer to take,
/// and x8 is no argument of it.
#[test]
fn a_declared_variadic_callee_that_returns_through_x8_keeps_its_result_buffer() {
    let call = |prototype: &str| {
        let assert = format!("prototype make_big {prototype}");
        let out = decompile_all("hiddenret_import_aarch64.so", &["--assert", &assert]);
        function(&out, "use_big", "0x10314").to_owned()
    };
    let kept = call("struct big make_big(int n, ...)");
    assert!(kept.contains("\n  make_big(&v1,2,x,x + 1);\n"), "{kept}");
    let vetoed = call("long make_big(int n, ...)");
    assert!(vetoed.contains("\n  make_big(2,x,x + 1);\n"), "{vetoed}");
}

/// With `passthrough off` nothing proves the export's statement complete (`arity_sound` is
/// computed only with it on), so the stub is unproven.
#[test]
fn a_bound_stub_whose_exports_list_nothing_proves_is_unproven() {
    let out = decompile_all("pltstub_bindnow_x86_64.so", &["--option", "passthrough", "off"]);
    assert_eq!(
        unproven(&out, "export_it", "0x1430"),
        "its export's recovered parameter list is not proven complete",
        "{out}"
    );
    assert!(function(&out, "export_it", "0x13d0").contains("printf"), "{out}");
}

/// DWARF declares the export, so its prototype accounts for the stub's call, and `thunknames`
/// gives the stub the declaration, its parameter's name included.
#[test]
fn a_bound_stub_of_an_export_whose_prototype_is_declared_passes_its_arguments() {
    let out = decompile_all("pltstub_bindnow_dwarf_x86_64.so", &[]);
    assert!(function(&out, "export_it", "0x13d0").starts_with("int export_it(int x)\n"), "{out}");
    let stub = function(&out, "export_it", "0x1430");
    assert!(stub.starts_with("int export_it_plt(int x)\n"), "{out}");
    let call = stub.lines().find(|line| line.contains("export_it(")).unwrap_or_else(|| panic!("{stub}"));
    assert!(call.contains("return export_it(") && call.contains("// tail-call"), "{stub}");
    assert!(!stub.contains("unproven tail call") && !stub.contains("printf"), "{stub}");
}

/// Debug info names a stub's prototype with its export's, so the stub declares one of its own.
/// Its lazily bound jump reaches the export all the same, with the arguments it declares.
#[test]
fn a_lazy_stub_that_declares_a_prototype_calls_its_export() {
    let out = decompile_all("pltstub_dwarf_x86_64.so", &[]);
    let put = function(&out, "put", "0x1010");
    assert!(put.starts_with("void put_plt(int *to,long value)\n"), "{out}");
    assert!(put.contains("  put(to,value); // tail-call\n"), "{out}");
    let scale = function(&out, "scale", "0x1020");
    assert!(scale.starts_with("double scale_plt(double x,int times)\n"), "{out}");
    assert!(scale.contains("  return scale(x,times); // tail-call\n"), "{out}");
    let (alone, err, code) = common::run_kuna(&["decompile", &common::fixture("pltstub_dwarf_x86_64.so"), "0x1020"]);
    assert_eq!(code, 0, "{alone}\n{err}");
    assert!(alone.contains("  return scale(x,times); // tail-call\n"), "{alone}");
}

/// `protoorder` states no `void(void)` recovery, so nothing states the export's prototype and
/// the stub is unproven.
#[test]
fn a_bound_stub_of_an_export_with_no_statement_is_unproven() {
    let out = decompile_all("pltstub_void_x86_64.so", &[]);
    assert!(function(&out, "tick", "0x13b0").starts_with("void tick(void)\n"), "{out}");
    assert_eq!(
        unproven(&out, "tick", "0x13f0"),
        "this decompile states no prototype for its export",
        "{out}"
    );
}

/// The export's seventh argument is on the stack, and `arity_sound` proves only a list of
/// registers complete: the stub's tail call passes six of the seven and says so.
#[test]
fn a_bound_stub_of_an_export_with_a_stack_argument_is_unproven() {
    let out = decompile_all("pltstub_stack_x86_64.so", &[]);
    assert!(function(&out, "export_stack", "0x13d0").contains("stacked %d"), "{out}");
    assert_eq!(
        unproven(&out, "export_stack", "0x1470"),
        "its export's recovered parameter list is not proven complete",
        "{out}"
    );
}

#[test]
fn a_real_jump_table_of_one_entry_stays_a_table() {
    let out = decompile_all("jumptable_one_x86_64", &[]);
    let text = function(&out, "one_entry", "0x100113b");
    assert!(text.contains("switch(") && text.contains("case 0x100114f:") && !text.contains("tail-call"), "{text}");
}

#[test]
fn a_project_defines_the_export_once_and_its_stub_under_a_name_of_its_own() {
    let lib = common::fixture("pltstub_ibt_x86_64.so");
    let dir = common::scratch_file("pltlocal-project-ibt", "d");
    let (out, err, code) = common::run_kuna(&["decompile-project", &lib, "-o", dir.to_str().unwrap()]);
    assert_eq!(code, 0, "{out}\n{err}");
    let c = std::fs::read_to_string(dir.join("pltstub_ibt_x86_64.so.c")).unwrap();
    let h = std::fs::read_to_string(dir.join("pltstub_ibt_x86_64.so.h")).unwrap();
    assert!(function(&c, "export_it", "0x14b0").starts_with("int export_it(int a0)\n"), "{c}");
    assert!(function(&c, "export_it", "0x1550").starts_with("int export_it_plt(int a0)\n"), "{c}");
    assert_eq!(h.matches("int export_it(").count(), 1, "{h}");
    assert!(h.contains("int export_it_plt(int a0);\n"), "{h}");
    assert!(!h.contains("multiple owning entries"), "{h}");
}

/// A project of the stub alone decompiles the export it leaves out by itself, as `decompile` and a
/// narrowed `decompile-all` do, so the stub takes the export's prototype and the header declares
/// the export the stub calls. Without that decompile the project states no prototype for the
/// export, and the stub is unproven.
#[test]
fn a_project_of_a_bound_stub_alone_takes_its_exports_prototype() {
    let lib = common::fixture("pltstub_bindnow_x86_64.so");
    let dir = common::scratch_file("pltlocal-project-stub", "d");
    let (out, err, code) =
        common::run_kuna(&["decompile-project", &lib, "--addr", "0x1430", "-o", dir.to_str().unwrap()]);
    assert_eq!(code, 0, "{out}\n{err}");
    let c = std::fs::read_to_string(dir.join("pltstub_bindnow_x86_64.so.c")).unwrap();
    let h = std::fs::read_to_string(dir.join("pltstub_bindnow_x86_64.so.h")).unwrap();
    let stub = function(&c, "export_it", "0x1430");
    assert!(stub.starts_with("int export_it_plt(int a0)\n"), "{c}");
    assert!(stub.contains("\n  return export_it(a0); // tail-call\n"), "{c}");
    assert!(h.contains("\n/* declared call targets */\nextern int export_it(int);\n"), "{h}");
    assert!(h.contains("\nint export_it_plt(int a0);\n"), "{h}");
}

/// `bump` is recovered `void`, which proves no return, so its stub is unproven, in a project as in
/// `decompile-all`; the project still declares `bump` once and builds `bump_and_read`'s call at
/// its body.
#[test]
fn a_project_warns_at_the_stub_of_an_export_whose_return_nothing_proves() {
    let lib = common::fixture("selfplt_x86_64.so");
    let dir = common::scratch_file("pltlocal-project", "d");
    let (out, err, code) = common::run_kuna(&["decompile-project", &lib, "-o", dir.to_str().unwrap()]);
    assert_eq!(code, 0, "{out}\n{err}");
    let c = std::fs::read_to_string(dir.join("selfplt_x86_64.so.c")).unwrap();
    let h = std::fs::read_to_string(dir.join("selfplt_x86_64.so.h")).unwrap();
    let why = "its export's recovered `void` return is not proven";
    assert!(function(&c, "bump", "0x1120").starts_with("void bump(int a0)\n"), "{c}");
    assert_eq!(unproven(&c, "bump", "0x1050"), why, "{c}");
    assert!(function(&c, "bump_and_read", "0x1150").contains("  bump(a0);\n"), "{c}");
    assert_eq!(h.matches("void bump(").count(), 1, "{h}");
    assert!(h.contains("void bump_plt(int a0);\n") && !h.contains("decompile failed"), "{h}");
    assert!(!h.contains("multiple owning entries"), "{h}");
    let all = decompile_all("selfplt_x86_64.so", &[]);
    assert_eq!(unproven(&all, "bump", "0x1050"), why, "{all}");
    let workers = common::scratch_file("pltlocal-project-jobs", "d");
    let (out, err, code) =
        common::run_kuna(&["decompile-project", &lib, "-o", workers.to_str().unwrap(), "--jobs", "2"]);
    assert_eq!(code, 0, "{out}\n{err}");
    // `--jobs` decompiles outside the callee-first order, so nothing states `bump` before its
    // stub, and the tail call says so.
    let parallel = std::fs::read_to_string(workers.join("selfplt_x86_64.so.c")).unwrap();
    assert_eq!(
        unproven(&parallel, "bump", "0x1050"),
        "this decompile states no prototype for its export",
        "{parallel}"
    );
}

/// `put` calls `number` in a case of a `switch`, a call the call graph does not have, so the
/// callee-first plan decompiles `put` first, holding the result as an integer. The first decompile
/// of `number` sends `put` back: it printed `*v1 = number(a0);` through an `unsigned long *`, which
/// converts the `double` instead of storing its bits.
#[test]
fn a_caller_decompiled_before_the_export_its_stub_reaches_is_decompiled_again() {
    let out = decompile_all("pltstub_early_riscv64.so", &[]);
    let put = function(&out, "put", "0x320");
    assert!(put.contains("(union { double from; unsigned long long to; }){ .from = number(a0) }).to;"), "{put}");
    assert!(function(&out, "number", "0x310").contains("  v1 = number(a0); // tail-call\n"), "{out}");
}

/// `buf_init`'s body leaves a0 as it came in, so its callers alone say that it returns a0:a1. Its
/// stub, a tail call since it is bound, filed a read of each register by itself, and callers that
/// disagree on the register withdraw the return: the export printed `void buf_init(void)`.
#[test]
fn a_bound_stub_does_not_withdraw_the_return_its_exports_callers_read() {
    let out = decompile_all("pltstub_buf_riscv64.so", &[]);
    let export = function(&out, "buf_init", "0x2a0");
    assert!(export.starts_with("undefined16 buf_init(unsigned long a0,unsigned int a1)\n"), "{export}");
    let stub = function(&out, "buf_init", "0x290");
    assert!(stub.contains("\n  return buf_init(a0,a1); // tail-call"), "{stub}");
}

/// `down` and `up` call each other through their stubs. `down` is decompiled before `up` has stated
/// that it returns a `double`, and is sent back once it has. That redo passes `up` one argument
/// instead of two, so it is dropped.
#[test]
fn a_caller_sent_back_keeps_the_arguments_its_first_decompile_passed() {
    let out = decompile_all("pltstub_mutual_x86_64.so", &[]);
    let down = function(&out, "down", "0x10a0");
    assert!(down.contains("  return (double)up(a0,a1 + -1) - "), "{down}");
}
