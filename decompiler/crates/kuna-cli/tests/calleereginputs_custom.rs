//! (kuna `calleereginputs custom`) A whole-binary x86-32 Windows run recovers a
//! callee-saved register (EBX/ESI/EDI) custom argument when the callee reads it
//! and every direct call site in the image sets it, leaves the counterexample
//! shapes untouched, and keeps callee and callers in agreement on every surface.
//!
//! The fixture `calleeregcustom_pe_i386.exe` is hand-assembled (nasm, recipe in
//! its `.asm`); it reproduces the issue's shape (`mov edi,N; push ...; call`) and
//! the save-only, one-site-unset, address-taken and also-reads-EDX
//! counterexamples. `calleeregflow_pe_i386.exe` (same recipe) places the
//! caller's write across a call, in a loop, and on one branch arm.
//! `vcall_pe_i386.exe` checks that `custom` keeps the virtual-call receiver `on`
//! gives, and `calleeregpushedx_pe_i386.exe` that a callee pushing its incoming
//! EDX for an import keeps the default. `calleeregeax_pe_i386.exe` (same recipe)
//! covers `usercall`: EAX, EDX and ECX arguments, a call result as the next
//! call's EAX, a second round, and the slot-reserving, unset-site and SEH-helper
//! counterexamples.
use crate::common;
use common::process;
use std::process::Command;

fn kuna() -> std::ffi::OsString {
    std::env::var_os("KUNA_TEST_BIN").unwrap_or_else(|| env!("CARGO_BIN_EXE_kuna").into())
}

fn run(args: &[&str]) -> (String, String, bool) {
    let output = Command::new(kuna()).args(args).output().expect("spawn kuna");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.success(),
    )
}

fn bodies(mode: &str, extra: &[&str]) -> std::collections::HashMap<String, String> {
    bodies_of("calleeregcustom_pe_i386.exe", mode, extra)
}

fn bodies_of(name: &str, mode: &str, extra: &[&str]) -> std::collections::HashMap<String, String> {
    bodies_at(&common::fixture(name), mode, extra)
}

fn bodies_at(path: &str, mode: &str, extra: &[&str]) -> std::collections::HashMap<String, String> {
    let mut command = Command::new(kuna());
    command.args(["decompile-all", path, "--option", "calleereginputs", mode, "--json"]).args(extra);
    let output = process::required_output(&mut command);
    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    document["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["address_hex"].as_str().unwrap().to_string(), f["code"].as_str().unwrap_or("").to_string()))
        .collect()
}

#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn custom_recovers_callee_saved_register_argument_two_sided() {
    let on = bodies("on", &[]);
    assert!(on["0x401000"].contains("int sub_401000(void)"), "on: no register argument:\n{}", on["0x401000"]);
    assert!(on["0x401060"].contains("sub_401000(1,2,3,4)"), "on: the EDI count is dropped:\n{}", on["0x401060"]);

    let custom = bodies("custom", &[]);
    assert!(
        custom["0x401000"].contains("int sub_401000(int a0)"),
        "custom: the EDI count is a parameter:\n{}",
        custom["0x401000"]
    );
    let caller = &custom["0x401060"];
    assert!(
        caller.contains("sub_401000(4,1,2,3,4)") && caller.contains("sub_401000(2,10,"),
        "custom: both calls pass the EDI count first:\n{caller}"
    );

    // edisave saves EDI and never reads it; esiarg's second site relies on the
    // ESI its first call, which reads ESI, left behind; takenfn's address is
    // stored in data; ediedx also reads EDX past its first branch, so it keeps
    // the ordinary resolution.
    for (callee, why) in [
        ("0x401020", "save-only"),
        ("0x401030", "one site's ESI crosses a call that reads ESI"),
        ("0x401040", "address-taken"),
        ("0x4010f0", "also reads EDX"),
    ] {
        assert_eq!(custom[callee], on[callee], "{callee} ({why}) must be unchanged");
    }
    assert!(custom["0x401030"].contains("sub_401030(void)"), "esiarg takes no argument:\n{}", custom["0x401030"]);
}

/// A whole `--raw-image` run is callee-first too, so `custom` decides a dump of
/// the same image. The address-taken counterexample stays unchanged there,
/// though no section says where its address is stored.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn custom_on_a_raw_dump_keeps_the_address_taken_callee() {
    let pe = std::fs::read(common::fixture("calleeregcustom_pe_i386.exe")).unwrap();
    let word = |at: usize, n: usize| pe[at..at + n].iter().rev().fold(0usize, |v, &b| v << 8 | b as usize);
    let header = word(0x3c, 4);
    let table = header + 24 + word(header + 20, 2);
    let mut raw = Vec::new();
    for s in (0..word(header + 6, 2)).map(|i| table + 40 * i) {
        let (va, size, at) = (word(s + 12, 4) - 0x1000, word(s + 16, 4), word(s + 20, 4));
        raw.resize(raw.len().max(va + size), 0);
        raw[va..va + size].copy_from_slice(&pe[at..at + size]);
    }
    let path = common::scratch_file("calleeregcustom-raw", "bin");
    std::fs::write(&path, &raw).unwrap();
    let load = ["--raw-image", "--target", "x86:LE:32:default:windows", "--base", "0x401000", "--entry", "0x401060"];
    let on = bodies_at(path.to_str().unwrap(), "on", &load);
    let custom = bodies_at(path.to_str().unwrap(), "custom", &load);
    assert!(custom["0x401000"].contains("int sub_401000(int a0)"), "raw custom:\n{}", custom["0x401000"]);
    assert!(custom["0x401060"].contains("sub_401000(4,1,2,3,4)"), "raw custom caller:\n{}", custom["0x401060"]);
    assert_eq!(custom["0x401040"], on["0x401040"], "0x401040 (address-taken) must be unchanged");
}

/// The caller half takes a write every path from the caller's entry makes before
/// the call: across a call that keeps the register, and a loop pointer rewritten
/// after each call. A write one branch bypasses, one a call to a callee that
/// reads the register crosses, and a loop whose back edge crosses the callee's
/// own call with no rewrite decide nothing.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn custom_takes_a_write_on_every_path_across_calls_and_loops() {
    let on = bodies_of("calleeregflow_pe_i386.exe", "on", &[]);
    let custom = bodies_of("calleeregflow_pe_i386.exe", "custom", &[]);
    assert!(on["0x401000"].contains("int sub_401000(void)"), "on: no ESI parameter:\n{}", on["0x401000"]);
    assert!(custom["0x401000"].contains("int sub_401000(struct_0 *a0)"), "custom: ESI is a parameter:\n{}", custom["0x401000"]);
    let caller = &custom["0x401060"];
    assert_eq!(caller.matches("sub_401000(").count(), 3, "three esiptr calls:\n{caller}");
    // The loop pointer is the integer local `v3`; the batch casts it to the
    // parameter's pointer type, as C requires.
    assert!(
        caller.contains("sub_401000(&dat_403000)")
            && caller.contains("sub_401000((struct_0 *)v3)")
            && caller.contains("sub_401000(&dat_403008)"),
        "custom: every esiptr call passes ESI (after helper, the loop pointer, in block):\n{caller}"
    );
    for (callee, why) in [
        ("0x401030", "its write crosses a call to a callee that reads ESI"),
        ("0x401040", "one arm of a branch bypasses the EDI write"),
        ("0x401050", "the back edge crosses its own call"),
    ] {
        assert_eq!(custom[callee], on[callee], "{callee} ({why}) must be unchanged");
        assert!(custom[callee].contains("(void)"), "{callee} ({why}) takes no argument:\n{}", custom[callee]);
    }
}

/// `custom` extends `on`: a virtual call through the vtable of the object in
/// ECX keeps its receiver, and the C table and COM calls keep the default.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn custom_keeps_the_virtual_call_receiver() {
    let off = bodies_of("vcall_pe_i386.exe", "off", &[]);
    let on = bodies_of("vcall_pe_i386.exe", "on", &[]);
    let custom = bodies_of("vcall_pe_i386.exe", "custom", &[]);
    assert!(off["0x401000"].contains("(*a0 + 8))(5);"), "off: no receiver:\n{}", off["0x401000"]);
    assert!(on["0x401000"].contains("(*a0 + 8))(a0,5);"), "on: the object is this:\n{}", on["0x401000"]);
    let mut keys: Vec<_> = on.keys().collect();
    keys.sort();
    assert_eq!(keys.len(), custom.len(), "custom decompiles the same functions");
    for k in keys {
        assert_eq!(custom[k], on[k], "{k}: custom must match on");
    }
    assert!(custom["0x401040"].contains("(*a0 + 0x10))(5);"), "C table call:\n{}", custom["0x401040"]);
    assert!(custom["0x401050"].contains("(*a0 + 0x14))(a0,7);"), "COM copy:\n{}", custom["0x401050"]);
    // comesi and crosscall hold the object in ESI, copied from ECX before a call
    // that clobbers ECX: the COM calls keep one interface and the C call no receiver.
    for (k, call) in [("0x401060", "(*v1 + 0x18))(v1,v2);"), ("0x4010a0", "(*v1 + 8))(5);")] {
        assert!(custom[k].contains(call) && off[k] == custom[k], "{k}:\n{}", custom[k]);
    }
    // ecxcopy copies ECX from ESI before loading the vtable from ESI.
    assert!(off["0x4010c0"].contains("(*a0 + 0x24))(6);"), "off ecxcopy:\n{}", off["0x4010c0"]);
    assert!(custom["0x4010c0"].contains("(*a0 + 0x24))(a0,6);"), "ecxcopy:\n{}", custom["0x4010c0"]);
    // gccsret stores this at [esp+4], behind the hidden return pointer.
    assert!(custom["0x4010d0"].contains("(*a1 + 0x28))(a0,a1);") && off["0x4010d0"] == custom["0x4010d0"], "gccsret:\n{}", custom["0x4010d0"]);
}

/// A callee that reads ESI and hands its incoming EDX on only as an import's
/// stack argument (`push edx`, which the opening-line walk takes for a save)
/// keeps the default: an ESI-only model would drop EDX and every argument behind
/// it, `RegOpenKeyA(v1)`.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn custom_leaves_a_callee_that_pushes_edx_for_a_call() {
    let on = bodies_of("calleeregpushedx_pe_i386.exe", "on", &[]);
    let custom = bodies_of("calleeregpushedx_pe_i386.exe", "custom", &[]);
    let call = |body: &str| {
        let at = body.find("RegOpenKeyA(").map(|i| i + "RegOpenKeyA(".len());
        at.and_then(|i| body[i..].find(')').map(|j| body[i..i + j].to_string())).unwrap_or_default()
    };
    assert_eq!(call(&on["0x401000"]).matches(',').count(), 2, "on: three arguments:\n{}", on["0x401000"]);
    for f in ["0x401000", "0x401020"] {
        assert_eq!(custom[f], on[f], "{f}: custom must match on");
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn off_is_unchanged_by_the_custom_extension() {
    let off = bodies("off", &[]);
    assert!(off["0x401000"].contains("sub_401000(void)"));
}

#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn custom_surfaces_agree_or_say_why_not() {
    let fixture = common::fixture("calleeregcustom_pe_i386.exe");

    // The serial project export prints the parameter in the `.c` and the `.h`.
    let dir = common::scratch_file("calleeregcustom", "kuna");
    let dir = dir.to_str().unwrap();
    let (_, stderr, ok) = run(&["decompile-project", &fixture, "-o", dir, "--option", "calleereginputs", "custom"]);
    assert!(ok, "decompile-project failed:\n{stderr}");
    let c = std::fs::read_to_string(format!("{dir}/calleeregcustom_pe_i386.exe.c")).unwrap();
    let h = std::fs::read_to_string(format!("{dir}/calleeregcustom_pe_i386.exe.h")).unwrap();
    assert!(c.contains("int sub_401000(int a0)") && c.contains("sub_401000(4,1,2,3,4)"), "project .c:\n{c}");
    assert!(h.contains("int sub_401000(int a0);"), "project .h:\n{h}");

    // A narrowed run decides its own functions and their direct callees from
    // the call graph: the callee alone, the caller alone, or both, as the
    // whole-binary run does.
    for addrs in [&["--addr", "0x401000"][..], &["--addr", "0x401060"], &["--addr", "0x401000", "--addr", "0x401060"]] {
        let narrowed = bodies("custom", addrs);
        if let Some(callee) = narrowed.get("0x401000") {
            assert!(callee.contains("int sub_401000(int a0)"), "narrowed callee {addrs:?}:\n{callee}");
        }
        if let Some(caller) = narrowed.get("0x401060") {
            assert!(caller.contains("sub_401000(4,1,2,3,4)"), "narrowed caller {addrs:?}:\n{caller}");
        }
    }
    // So does `kuna decompile`, text and JSON.
    let (text, stderr, ok) = run(&["decompile", &fixture, "0x401060", "--addr", "--option", "calleereginputs", "custom"]);
    assert!(ok && text.contains("sub_401000(4,1,2,3,4)"), "decompile caller:\n{text}\n{stderr}");
    let (text, stderr, ok) = run(&["decompile", &fixture, "0x401000", "--addr", "--option", "calleereginputs", "custom"]);
    assert!(ok && text.contains("int sub_401000(int a0)"), "decompile callee:\n{text}\n{stderr}");
    let (json, _, ok) = run(&["decompile", &fixture, "0x401000", "--addr", "--json", "--option", "calleereginputs", "custom"]);
    assert!(ok && json.contains("int sub_401000(int a0)"), "decompile --json callee:\n{json}");
    let (text, _, ok) = run(&["decompile", &fixture, "0x401060", "--addr"]);
    assert!(ok && text.contains("sub_401000(1,2,3,4)"), "default decompile caller:\n{text}");
    let narrowed = common::scratch_file("calleeregcustom-narrowed", "kuna");
    let narrowed = narrowed.to_str().unwrap();
    let (_, stderr, ok) =
        run(&["decompile-project", &fixture, "-o", narrowed, "--addr", "0x401060", "--option", "calleereginputs", "custom"]);
    let c = std::fs::read_to_string(format!("{narrowed}/calleeregcustom_pe_i386.exe.c")).unwrap_or_default();
    assert!(ok && c.contains("sub_401000(4,1,2,3,4)"), "narrowed project .c:\n{c}\n{stderr}");

    // A whole-binary run outside the callee-first order decides nothing, and
    // says so.
    let (_, stderr, _) =
        run(&["decompile-all", &fixture, "--option", "protoorder", "off", "--option", "calleereginputs", "custom"]);
    assert!(stderr.contains("acts on a whole-binary run only in the callee-first order"), "protoorder off:\n{stderr}");

    // A worker pool cannot hold the whole-image decision, so naming it is refused.
    let (_, stderr, ok) = run(&["decompile-all", &fixture, "--jobs", "2", "--option", "calleereginputs", "custom"]);
    assert!(!ok && stderr.contains("calleereginputs custom and --jobs are exclusive"), "--jobs:\n{stderr}");

    // A streamed export prints in decompile order and warns that `custom` is inert.
    let stream = common::scratch_file("calleeregcustom-stream", "kuna");
    let (_, stderr, ok) = run(&[
        "decompile-project",
        &fixture,
        "-o",
        stream.to_str().unwrap(),
        "--stream",
        "--option",
        "calleereginputs",
        "custom",
    ]);
    assert!(ok && stderr.contains("calleereginputs custom has no effect"), "--stream:\n{stderr}");
}

#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn usercall_recovers_eax_edx_ecx_arguments_two_sided() {
    let custom = bodies_of("calleeregeax_pe_i386.exe", "custom", &[]);
    let user = bodies_of("calleeregeax_pe_i386.exe", "usercall", &[]);
    for (callee, signature) in [
        ("0x401000", "int sub_401000(int a0,int a1)"),
        ("0x401010", "int sub_401010(int a0)"),
        ("0x401020", "int sub_401020(int a0,int a1)"),
        ("0x401030", "int sub_401030(int a0,struct_0 *a1)"),
        ("0x401060", "int sub_401060(int a0)"),
    ] {
        assert!(user[callee].contains(signature), "usercall: {signature}:\n{}", user[callee]);
        assert!(!custom[callee].contains(signature), "custom takes no EAX:\n{}", custom[callee]);
    }
    let entry = &user["0x4010b0"];
    for call in [
        "sub_401010(sub_401000(5,3))",
        "sub_401020(2,dat_403020)",
        "sub_401030(dat_403020,&dat_403000)",
        "sub_401040(4)",
        "sub_401060(6)",
        "sub_4010a0()",
        "sub_401080()",
        "sub_401160()",
        "sub_401190()",
    ] {
        assert!(entry.contains(call), "usercall: {call}:\n{entry}");
    }
    assert!(user["0x401060"].contains("sub_401000(a0,9)"), "forward passes its EAX on:\n{}", user["0x401060"]);

    // slot's `push eax` only reserves a local; eaxhalf's one site is unset's
    // first instruction, whose EAX is unset's own; sehish links an SEH frame;
    // bytelocal's ECX only sits in the slot its `push ecx` reserves; stackarg
    // pushes its ECX for a call, which a reserved slot looks the same as.
    for (callee, why) in [
        ("0x401040", "slot"),
        ("0x401070", "unset site"),
        ("0x401080", "SEH helper"),
        ("0x4010a0", "unset"),
        ("0x401160", "byte local"),
        ("0x401190", "stack argument"),
    ] {
        assert_eq!(user[callee], custom[callee], "{callee} ({why}) must be unchanged");
    }
    assert!(user["0x401070"].contains("int sub_401070(void)"), "eaxhalf:\n{}", user["0x401070"]);
    assert!(user["0x401080"].contains("int sub_401080(void)"), "sehish:\n{}", user["0x401080"]);

    let fixture = common::fixture("calleeregeax_pe_i386.exe");
    let (_, stderr, ok) = run(&["decompile-all", &fixture, "--jobs", "2", "--option", "calleereginputs", "usercall"]);
    assert!(!ok && stderr.contains("calleereginputs usercall and --jobs are exclusive"), "--jobs:\n{stderr}");
}

#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn usercall_decides_a_selected_caller_and_its_callees() {
    let fixture = common::fixture("calleeregeax_pe_i386.exe");
    let (text, stderr, ok) = run(&["decompile", &fixture, "0x4010b0", "--addr", "--option", "calleereginputs", "usercall"]);
    assert!(ok, "decompile failed:\n{stderr}");
    // `forward` is decided by the second round; a selection synthesizes no
    // struct for the callee's pointer, so `buf` prints as its address.
    for call in [
        "sub_401010(sub_401000(5,3))",
        "sub_401020(2,dat_403020)",
        "sub_401030(dat_403020,0x403000)",
        "sub_401040(4)",
        "sub_401060(6)",
        "sub_4010a0()",
        "sub_401080()",
        "sub_401160()",
        "sub_401190()",
    ] {
        assert!(text.contains(call), "selection: {call}:\n{text}");
    }
    let (text, _, ok) = run(&["decompile", &fixture, "0x401020", "--addr", "--option", "calleereginputs", "usercall"]);
    assert!(ok && text.contains("int sub_401020(int a0,int a1)"), "selected callee:\n{text}");
}

/// Off x86-32 Windows the value is inert, so naming it changes nothing: the
/// text surface still takes `--raw`, and prints what it prints without it.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn naming_custom_off_target_changes_nothing() {
    let fixture = common::fixture("passthrough_bodyreads_x86_64");
    let (without, stderr, ok) = run(&["decompile", &fixture, "mix", "--raw"]);
    assert!(ok, "--raw:\n{stderr}");
    for value in ["custom", "usercall"] {
        let (with, stderr, ok) = run(&["decompile", &fixture, "mix", "--raw", "--option", "calleereginputs", value]);
        assert!(ok, "{value}: --raw refused off target:\n{stderr}");
        assert_eq!(with, without, "{value}: output changed off target");
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn usercall_leaves_a_borland_image_to_custom() {
    // The same code in an image naming Borland: Delphi and C++Builder pass EAX,
    // EDX and ECX everywhere, so `usercall` decides as `custom` does.
    let bytes = std::fs::read(common::fixture("calleeregeax_pe_i386.exe")).unwrap();
    let at = bytes.windows(7).position(|w| w == b"Acmecor").expect("vendor tag slot");
    let mut patched = bytes.clone();
    patched[at..at + 7].copy_from_slice(b"Borland");
    let path = common::scratch_file("calleeregeax-borland", "exe");
    std::fs::write(&path, &patched).unwrap();
    let path = path.to_str().unwrap();
    assert_eq!(bodies_at(path, "usercall", &[]), bodies_at(path, "custom", &[]));
}
