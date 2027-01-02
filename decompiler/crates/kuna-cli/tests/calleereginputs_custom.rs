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
//! counterexamples. `calleeregrich_pe_i386.exe` is the same code behind the Rich
//! header Microsoft's linker writes, which is what the default (`auto`) asks for.
//! In `calleeregloss_pe_i386.exe` one decision would cost another call its
//! argument, and one callee reads ECX past its stack probe;
//! `calleeregkeep_pe_i386.exe` holds the same where no parameter count or
//! finished body shows it. In `calleeregstack_pe_i386.exe` the callees only push
//! the register for a call.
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
    all_bodies(path, &[&["--option", "calleereginputs", mode], extra].concat())
}

fn all_bodies(path: &str, args: &[&str]) -> std::collections::HashMap<String, String> {
    let mut command = Command::new(kuna());
    command.args(["decompile-all", path, "--json"]).args(args);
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
        "sub_401190(3,dat_403020)",
    ] {
        assert!(entry.contains(call), "usercall: {call}:\n{entry}");
    }
    assert!(user["0x401060"].contains("sub_401000(a0,9)"), "forward passes its EAX on:\n{}", user["0x401060"]);

    // slot's `push eax` only reserves a local; eaxhalf's one site is unset's
    // first instruction, whose EAX is unset's own; sehish links an SEH frame;
    // bytelocal's ECX only sits in the slot its `push ecx` reserves. stackarg,
    // which pushes its ECX for a call that reads the word, is decided (above).
    for (callee, why) in [
        ("0x401040", "slot"),
        ("0x401070", "unset site"),
        ("0x401080", "SEH helper"),
        ("0x4010a0", "unset"),
        ("0x401160", "byte local"),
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
        "sub_401190(3,dat_403020)",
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

/// With no option named, a whole-binary run of a 32-bit PE with a Rich header
/// decides as `usercall` does, and one without it as `on` does. A named value
/// always wins.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn the_default_is_usercall_only_behind_a_rich_header() {
    let rich = common::fixture("calleeregrich_pe_i386.exe");
    let plain = common::fixture("calleeregeax_pe_i386.exe");
    let default = all_bodies(&rich, &[]);
    let entry = &default["0x4010b0"];
    for call in ["sub_401010(sub_401000(5,3))", "sub_401020(2,dat_403020)", "sub_401060(6)"] {
        assert!(entry.contains(call), "default: {call}:\n{entry}");
    }
    assert!(default["0x401020"].contains("int sub_401020(int a0,int a1)"), "default callee:\n{}", default["0x401020"]);
    assert_eq!(default, bodies_at(&rich, "usercall", &[]), "Rich header: the default is usercall");
    assert_eq!(default, bodies_at(&rich, "auto", &[]), "naming auto is the default");
    assert_eq!(all_bodies(&plain, &[]), bodies_at(&plain, "on", &[]), "no Rich header: the default is on");
    // The two images hold the same code, so a named value prints the same.
    for value in ["off", "on", "custom", "usercall"] {
        assert_eq!(bodies_at(&rich, value, &[]), bodies_at(&plain, value, &[]), "{value} must win over the default");
    }
    assert_ne!(default, bodies_at(&rich, "on", &[]), "the fixture must tell the two apart");

    // Either mark of the header broken is no Rich header.
    let bytes = std::fs::read(&rich).unwrap();
    for mark in [&b"Rich"[..], &[0x44 ^ 0x34, 0x61 ^ 0x12, 0x6e ^ 0x5a, 0x53 ^ 0x5a]] {
        let at = bytes.windows(4).position(|w| w == mark).expect("header mark");
        let mut broken = bytes.clone();
        broken[at] ^= 1;
        let path = common::scratch_file("calleeregrich-broken", "exe");
        std::fs::write(&path, &broken).unwrap();
        let path = path.to_str().unwrap();
        assert_eq!(all_bodies(path, &[]), bodies_at(path, "on", &[]), "broken header at {at:#x}");
    }
}

/// The serial project export is a whole-binary run too.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn the_default_project_export_is_usercall() {
    let fixture = common::fixture("calleeregrich_pe_i386.exe");
    let export = |extra: &[&str]| {
        let dir = common::scratch_file("calleeregrich", "kuna");
        let dir = dir.to_str().unwrap();
        let (_, stderr, ok) = run(&[&["decompile-project", &fixture, "-o", dir], extra].concat());
        assert!(ok && !stderr.contains("calleereginputs"), "{extra:?}:\n{stderr}");
        ["c", "h"].map(|x| std::fs::read_to_string(format!("{dir}/calleeregrich_pe_i386.exe.{x}")).unwrap())
    };
    let default = export(&[]);
    assert_eq!(default, export(&["--option", "calleereginputs", "usercall"]));
    assert!(default[0].contains("sub_401010(sub_401000(5,3))"), ".c:\n{}", default[0]);
    assert!(default[1].contains("int sub_401020(int a0,int a1);"), ".h:\n{}", default[1]);
    // A narrowed export decides its own functions and their callees.
    let narrowed = export(&["--addr", "0x4010b0"]);
    assert!(narrowed[0].contains("sub_401010(sub_401000(5,3))"), "narrowed .c:\n{}", narrowed[0]);
    // A streamed export and a pool cannot decide: `on`, unsaid.
    for extra in [&["--stream"][..], &["--jobs", "2"]] {
        let on = export(&[extra, &["--option", "calleereginputs", "on"]].concat());
        assert_eq!(export(extra), on, "{extra:?}");
        assert!(!on[0].contains("sub_401000(5,3)"), "{extra:?}:\n{}", on[0]);
    }
}

/// A run that cannot hold the whole-image decision refuses or warns about a
/// value the user named. The default is nobody's request, so there it is `on`,
/// with the same output, the same stderr and the same exit status. A selection
/// decides, and says nothing of it.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn the_default_is_silent_where_a_named_value_is_refused() {
    let fixture = common::fixture("calleeregrich_pe_i386.exe");
    let fixture = fixture.as_str();
    let caller = ["decompile", fixture, "0x4010b0", "--addr"];
    let whole = ["decompile-all", fixture];
    let said = "calleereginputs usercall";
    // A pool's progress lines carry times.
    let untimed = |(out, err, ok): (String, String, bool)| {
        let err: Vec<String> = err.lines().filter(|l| !l.starts_with("[kuna --jobs]")).map(String::from).collect();
        (out, err, ok)
    };
    for (args, named) in [
        ([&whole[..], &["--jobs", "2"]].concat(), said),
        ([&whole[..], &["--option", "protoorder", "off"]].concat(), said),
        (vec!["decompile-graph", fixture], said),
        ([&caller[..], &["--kassert", "nop:0x4010b0"]].concat(), said),
        (vec!["functions", fixture], ""),
        (vec!["xrefs", fixture, "--to", "0x401000"], ""),
    ] {
        let (out, err, ok) = run(&args);
        assert!(ok, "{args:?} failed:\n{err}");
        assert!(!err.contains("calleereginputs"), "{args:?} must not mention the default:\n{err}");
        if !matches!(args[0], "functions" | "xrefs") {
            let on = run(&[&args[..], &["--option", "calleereginputs", "on"]].concat());
            assert_eq!(untimed((out, err, ok)), untimed(on), "{args:?}: the default must be `on`");
            let (_, err, _) = run(&[&args[..], &["--option", "calleereginputs", "usercall"]].concat());
            assert!(err.contains(named), "{args:?}: a named value must still say so:\n{err}");
        }
    }
    for args in [
        [&whole[..], &["--addr", "0x4010b0"]].concat(),
        [&whole[..], &["--functions", "sub_4010b0"]].concat(),
        caller.to_vec(),
        vec!["decompile", fixture, "sub_4010b0"],
        [&caller[..], &["--json"]].concat(),
        [&caller[..], &["--raw"]].concat(),
        [&caller[..], &["--regions"]].concat(),
    ] {
        let (out, err, ok) = run(&args);
        assert!(ok && !err.contains("calleereginputs"), "{args:?}:\n{err}");
        // `--raw` and `--regions` print the function decided, once.
        for call in ["sub_401010(sub_401000(5,3))", "sub_401020(2,dat_403020)", "sub_401060(6)"] {
            assert_eq!(out.matches(call).count(), 1, "{args:?}: {call}:\n{out}");
        }
    }
}

/// `calleeregstack_pe_i386.exe`: a function that only pushes EAX for a call
/// takes it where the call takes the word pushed and every site sets EAX. A
/// slot `push eax` reserves for a local, an empty class the callee never reads,
/// a value written over it (`fstp [esp]`, an object built in place), a zeroed
/// register and one some caller leaves alone are no parameter.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn a_scratch_register_only_pushed_for_a_call_is_a_parameter() {
    let fixture = common::fixture("calleeregstack_pe_i386.exe");
    let on = bodies_at(&fixture, "on", &[]);
    let default = all_bodies(&fixture, &[]);
    let json = |addr: &str| all_bodies(&fixture, &["--addr", addr]).remove(addr).unwrap();
    for (addr, arity, call, was) in [
        // handed(EAX a, b): sink3(b, a, b)
        ("0x401070", 2, "sub_401010(a1,a0,a1);", "sub_401010(a0,v1,a0);"),
        // cleaned(EAX a): a cdecl callee
        ("0x401090", 1, "sub_401030(a0);", "sub_401030();"),
        // imported(EAX ms)
        ("0x4010a0", 1, "Sleep(a0);", "Sleep(v1);"),
        // again(EAX v, n): calls itself with EAX set
        ("0x4010b0", 2, "sub_401010(a0,a1,1);", "sub_401010();"),
        // pair(ECX a, EDX b)
        ("0x401210", 2, "sub_401010(a1,a0,a1);", "sub_401010("),
    ] {
        assert!(on[addr].contains(was), "on {addr}:\n{}", on[addr]);
        let (text, stderr, ok) = run(&["decompile", &fixture, addr, "--addr"]);
        assert!(ok, "{addr}:\n{stderr}");
        for body in [&default[addr], &text, &json(addr)] {
            let signature = body.lines().find(|l| l.contains("sub_")).unwrap_or_default();
            assert_eq!(signature.matches(" a").count() + signature.matches(",").count(), 2 * arity - 1, "{addr}:\n{body}");
            assert!(body.contains(call), "{addr}:\n{body}");
        }
    }
    assert!(default["0x4010b0"].contains("sub_4010b0(9,0);"), "the recursion:\n{}", default["0x4010b0"]);
    // reserved, tagged, floated, built, zeroed, unset
    for addr in ["0x4010e0", "0x401100", "0x401110", "0x401130", "0x401150", "0x401170"] {
        assert_eq!(default[addr], on[addr], "{addr}");
        let (text, ..) = run(&["decompile", &fixture, addr, "--addr"]);
        let (single, ..) = run(&["decompile", &fixture, addr, "--addr", "--option", "calleereginputs", "on"]);
        assert_eq!(text, single, "{addr}");
    }
    let callers = &default["0x401180"];
    for call in ["sub_401070(7,4);", "sub_401090(0xb);", "sub_4010a0(0x14);", "sub_4010b0(8,2);", "sub_401170();"] {
        assert!(callers.contains(call), "callers: {call}:\n{callers}");
    }
}

/// `guessed` reloads its object from the frame after two calls whose pops the
/// stack solver guesses, so the EDI it computes for `ediarg` would come from the
/// slot the string for `take` was pushed to, and `take` would lose the string.
/// That decision is taken back, in the callee and its caller; `plain`'s stands.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn a_decision_that_costs_a_call_its_argument_is_undone() {
    let fixture = common::fixture("calleeregloss_pe_i386.exe");
    let on = bodies_at(&fixture, "on", &[]);
    for decided in [all_bodies(&fixture, &[]), bodies_at(&fixture, "custom", &[]), bodies_at(&fixture, "usercall", &[])] {
        assert!(decided["0x401050"].contains("sub_401020((int)\"argument\")"), "take:\n{}", decided["0x401050"]);
        for f in ["0x401030", "0x401050"] {
            assert_eq!(decided[f], on[f], "{f} must be what `on` prints");
        }
        assert!(decided["0x401040"].contains("int sub_401040(int *a0,int a1)"), "plain:\n{}", decided["0x401040"]);
        assert!(decided["0x4010a0"].contains("sub_401040(&dat_403000,5)"), "fine:\n{}", decided["0x4010a0"]);
    }
    // So is a selection's.
    let selected = bodies_at(&fixture, "usercall", &["--addr", "0x401050", "--addr", "0x4010a0"]);
    // (Without the callees decompiled first, the arguments take no types from them.)
    assert_eq!(selected["0x401050"], on["0x401050"].replace("(int)\"", "\""), "selected caller");
    assert!(selected["0x4010a0"].contains("sub_401040(0x403000,5)"), "selected:\n{}", selected["0x4010a0"]);
}

/// The argument such a decision costs is missed by nobody's parameter count when
/// the call is to an import through its `jmp [iat]` stub, through a pointer, or
/// to a callee that pops more than it reads. Those decisions are taken back too.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn a_lost_argument_no_parameter_count_shows_is_undone() {
    let fixture = common::fixture("calleeregkeep_pe_i386.exe");
    let on = bodies_at(&fixture, "on", &[]);
    for decided in [all_bodies(&fixture, &[]), bodies_at(&fixture, "custom", &[])] {
        for (caller, callee, calls) in [
            ("0x401110", "0x401100", &["FooBar(\"argument\")", "FooBar(7)"][..]),
            ("0x401170", "0x401160", &["dat_403024)(\"argument\")", "dat_403024)(7)"]),
            ("0x4011d0", "0x4011c0", &["sub_4010f0((int)\"argument\",1)", "sub_4010f0(7,1)"]),
        ] {
            for call in calls {
                assert!(decided[caller].contains(call), "{call}:\n{}", decided[caller]);
            }
            assert_eq!(decided[caller], on[caller], "{caller} must be what `on` prints");
            assert_eq!(decided[callee], on[callee], "{callee} must be what `on` prints");
        }
    }
}

/// `message` pushes ECX for an import below the frame it reserved, and `guts`
/// stores EDX into a structure it hands to a callback. Neither shows as a use in
/// the finished body, so only the instructions say the callee takes the register:
/// `usercall` keeps both, and `custom`, which has no ECX, leaves them to `on`.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn a_register_only_the_instructions_show_is_kept() {
    let fixture = common::fixture("calleeregkeep_pe_i386.exe");
    let on = bodies_at(&fixture, "on", &[]);
    assert!(on["0x401050"].contains("Format(v1,0x40,a1,a0)"), "on:\n{}", on["0x401050"]);
    assert!(on["0x401080"].contains("sub_401080(void *a0,unsigned int a1,int a2)"), "on:\n{}", on["0x401080"]);
    let default = all_bodies(&fixture, &[]);
    let (message, guts, entry) = (&default["0x401050"], &default["0x401080"], &default["0x401000"]);
    assert!(message.contains("sub_401050(unsigned int a0,void *a1,unsigned int a2)"), "message:\n{message}");
    assert!(message.contains("Format(v1,0x40,a2,a0)"), "message keeps its last argument:\n{message}");
    assert_eq!(guts, &on["0x401080"], "guts keeps EDX");
    assert!(entry.contains("sub_401050(6,&dat_403000,"), "message's caller:\n{entry}");
    assert!(entry.contains("sub_401080(&dat_403000,9,4)"), "guts' caller:\n{entry}");
    let custom = bodies_at(&fixture, "custom", &[]);
    for f in ["0x401050", "0x401080"] {
        assert_eq!(custom[f], on[f], "custom: {f} must be what `on` prints");
    }
}

/// `keeps` holds its pointer in EDX across a call to `mix`, which writes EBX
/// unsaved and leaves EDX alone. Taking EBX as an argument must not turn that
/// evidence off, or the pointer is gone after the call.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn a_decided_callee_still_keeps_a_register_it_never_writes() {
    let fixture = common::fixture("calleeregkeep_pe_i386.exe");
    let on = bodies_at(&fixture, "on", &[]);
    assert!(on["0x401220"].contains("*a0 = sub_401240();"), "on:\n{}", on["0x401220"]);
    let default = all_bodies(&fixture, &[]);
    let keeps = &default["0x401220"];
    assert!(keeps.contains("sub_401220(int *a0)") && keeps.contains("*a0 = sub_401240(3,5);"), "keeps:\n{keeps}");
}

/// `on` prints the slot a prologue `push ecx` reserves as an argument of the
/// `int3` in `trap`, and of `report` in `init`. Taking EDI or ESI drops it, which
/// costs neither an argument, so both decisions stand.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn a_decision_that_drops_only_junk_stands() {
    let fixture = common::fixture("calleeregkeep_pe_i386.exe");
    let on = bodies_at(&fixture, "on", &[]);
    assert!(on["0x401250"].contains("swi(3))(a0);"), "on:\n{}", on["0x401250"]);
    assert!(on["0x401290"].contains("sub_4012c0(6,(int)\"argument\",0x7b,a0);"), "on:\n{}", on["0x401290"]);
    for decided in [all_bodies(&fixture, &[]), bodies_at(&fixture, "custom", &[])] {
        let (trap, init, rest) = (&decided["0x401250"], &decided["0x401290"], &decided["0x4012e0"]);
        assert!(trap.contains("a0->field_0x4"), "trap:\n{trap}");
        assert!(init.contains("sub_401290(int *a0)") && init.contains("*a0 + 0x1c))(a0);"), "init:\n{init}");
        assert!(init.contains("sub_4012c0(6,(int)\"argument\",0x7b);"), "init:\n{init}");
        for call in ["sub_401250(", "sub_401290("] {
            assert!(rest.contains(call) && !rest.contains(&format!("{call})")), "rest:\n{rest}");
        }
    }
}

/// `nonzero` returns a bool, so the caller's EAX reaches its return, and its
/// padding (`add eax,0`, `nop dword [eax+eax+0]`) reads nothing. `byval` builds a
/// by-value argument in the slot its `push ecx` reserves below the frame, and
/// `tagged` passes that slot to a callee that pops it without reading it. None of
/// them takes a register, so each prints as `on` prints it. `relay` and `relay2`
/// push ECX below their frame for a callee that reads it, or that pops nothing
/// and may read it as a variadic argument, and take ECX.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn padding_and_a_slot_built_in_place_read_no_register() {
    let fixture = common::fixture("calleeregkeep_pe_i386.exe");
    let on = bodies_at(&fixture, "on", &[]);
    let default = all_bodies(&fixture, &[]);
    for decided in [&default, &bodies_at(&fixture, "custom", &[])] {
        for f in ["0x401380", "0x4013e0", "0x401420"] {
            assert_eq!(decided[f], on[f], "{f}");
        }
        let rest = &decided["0x4012e0"];
        for call in ["sub_401380((char *)&dat_403000,5);", "sub_4013e0(dat_403000);", "sub_401420(dat_403008);"] {
            assert!(rest.contains(call), "rest:\n{rest}");
        }
    }
    let rest = &default["0x4012e0"];
    assert!(rest.contains("sub_401440(&dat_403000);") && !rest.contains("sub_401450()"), "rest:\n{rest}");
}

/// `probed` reads ECX and EDX after the call that reserves its frame, where its
/// finished body loses ECX and keeps EDX; `relayed` only hands that ECX on to its
/// first callee. `usercall` takes both in either, so the prototypes `on` prints
/// keep their arity and the calls pass both values.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn usercall_takes_ecx_with_edx_past_a_stack_probe() {
    let fixture = common::fixture("calleeregloss_pe_i386.exe");
    let on = bodies_at(&fixture, "on", &[]);
    assert!(on["0x4010c0"].contains("int sub_4010c0(unsigned int a0,int a1)"), "on:\n{}", on["0x4010c0"]);
    assert!(on["0x401120"].contains("int sub_401120(unsigned int a0,int a1)"), "on:\n{}", on["0x401120"]);
    assert!(on["0x401000"].contains("sub_4010c0()"), "on: the call drops both:\n{}", on["0x401000"]);
    let default = all_bodies(&fixture, &[]);
    assert!(default["0x4010c0"].contains("int sub_4010c0(unsigned int a0,int a1)"), "callee:\n{}", default["0x4010c0"]);
    assert!(default["0x401000"].contains("sub_4010c0(0x403000,6)"), "caller:\n{}", default["0x401000"]);
    assert_eq!(default["0x401120"], on["0x401120"], "relayed");
    assert!(default["0x4010c0"].contains("sub_401120(0x403000,9)"), "relayed's caller:\n{}", default["0x4010c0"]);
}

/// Light discovery (`reliable`, `fast`) lists few functions, and a run by
/// address fewer still: the callers are then found in the bytes, so every mode
/// and surface prints the arguments.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn a_single_run_decides_under_every_discovery() {
    let fixture = common::fixture("calleeregrich_pe_i386.exe");
    for mode in ["reliable", "fast", "aggressive"] {
        for select in [&["0x4010b0", "--addr"][..], &["sub_4010b0"]] {
            for json in [&[][..], &["--json"]] {
                let args = [&["decompile", &fixture, "--mode", mode], select, json].concat();
                let (out, err, ok) = run(&args);
                assert!(ok, "{args:?}:\n{err}");
                for call in ["sub_401010(sub_401000(5,3))", "sub_401020(2,dat_403020)", "sub_401060(6)"] {
                    assert!(out.contains(call), "{args:?}: {call}:\n{out}");
                }
            }
        }
    }
}

/// `calleeregbound_pe_i386.exe`: a callee of more instructions than a decision
/// may spend is not decompiled for its reads, in any run of one function; one a
/// few instructions long is.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn a_single_run_leaves_a_large_callee_alone() {
    let fixture = common::fixture("calleeregbound_pe_i386.exe");
    for extra in [&[][..], &["--json"], &["--mode", "reliable"]] {
        let of = |addr: &str| run(&[&["decompile", &fixture, addr, "--addr"], extra].concat()).0;
        let (large, small) = (of("0x401020"), of("0x401040"));
        assert!(large.contains("sub_401130();"), "{extra:?}:\n{large}");
        assert!(small.contains("sub_4010b0(8);"), "{extra:?}:\n{small}");
    }
}

/// A function prints in a list what it prints alone, whatever the others are
/// and in any order: each has its own budget, decision and redo, so one that is
/// over its budget stays as it is beside small ones, and one decided beside a
/// caller that cannot afford the callee keeps its decision.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn a_function_prints_in_a_list_what_it_prints_alone() {
    for name in ["calleeregbound_pe_i386.exe", "calleeregrich_pe_i386.exe", "calleeregstack_pe_i386.exe"] {
        let fixture = common::fixture(name);
        for mode in ["reliable", "aggressive"] {
            let of = |list: &[String]| {
                let select: Vec<&str> = list.iter().flat_map(|a| ["--addr", a.as_str()]).collect();
                all_bodies(&fixture, &[&["--mode", mode, "--option", "structsynth", "off"], &select[..]].concat())
            };
            let mut all: Vec<String> = all_bodies(&fixture, &["--mode", mode]).into_keys().collect();
            all.sort();
            let alone: Vec<String> = all.iter().map(|a| of(std::slice::from_ref(a)).remove(a).unwrap()).collect();
            let halves: Vec<String> = all.iter().step_by(2).cloned().collect();
            let back: Vec<String> = all.iter().rev().cloned().collect();
            for list in [&all, &back, &halves] {
                let bodies = of(list);
                for (entry, alone) in all.iter().zip(&alone).filter(|(entry, _)| list.contains(entry)) {
                    assert_eq!(&bodies[entry], alone, "{name} {mode}: {entry} in {list:?}");
                }
            }
        }
    }
    // Over its budget, beside a function a few instructions long.
    let fixture = common::fixture("calleeregbound_pe_i386.exe");
    let (list, err, ok) = run(&["decompile-all", &fixture, "--functions", "sub_401130,sub_401040"]);
    assert!(ok && list.contains("sub_401130(void)"), "{err}{list}");
    // The export of a list decides the same way.
    let fixture = common::fixture("calleeregrich_pe_i386.exe");
    let out = common::scratch_file("calleeregrich-list", "kuna");
    let select = ["--addr", "0x401190", "--addr", "0x4010b0", "-o", out.to_str().unwrap()];
    let (_, err, ok) = run(&[&["decompile-project", &fixture], &select[..]].concat());
    assert!(ok, "{err}");
    let c = std::fs::read_to_string(out.join("calleeregrich_pe_i386.exe.c")).unwrap();
    for call in ["sub_401010(sub_401000(5,3))", "sub_401190(3,dat_403020)", "sub_401190(unsigned int a0,int a1)"] {
        assert!(c.contains(call), "{call}:\n{c}");
    }
}

/// `saves` only saves ESI and EDI, and reads them past a call that does not
/// return: the padding after another call of the same function shows that. A
/// function nothing refers to calls `lone` with EAX unset, and never runs.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn code_that_never_runs_decides_no_register() {
    let fixture = common::fixture("calleeregbound_pe_i386.exe");
    for mode in ["reliable", "aggressive"] {
        let of = |addr: &str| run(&["decompile", &fixture, addr, "--addr", "--mode", mode]).0;
        let (saves, caller, lone) = (of("0x4010d0"), of("0x401060"), of("0x401090"));
        assert!(saves.replace("int4", "int").contains("void sub_4010d0(int a0)"), "{mode}:\n{saves}");
        assert!(caller.contains("sub_4010d0(3);"), "{mode}:\n{caller}");
        assert!(lone.contains("sub_401120(9);"), "{mode}:\n{lone}");
    }
    let whole = all_bodies(&fixture, &[]);
    assert!(whole["0x4010d0"].contains("void sub_4010d0(int a0)"), "{}", whole["0x4010d0"]);
    assert!(whole["0x401060"].contains("sub_4010d0(3);"), "{}", whole["0x401060"]);
}

/// A directive leaves the decision standing, in the text as in `--json`, and
/// names a variable of the text printed without it.
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn a_directive_keeps_the_register_arguments() {
    let fixture = common::fixture("calleeregrich_pe_i386.exe");
    let types = common::scratch_file("calleeregrich-types", "h");
    std::fs::write(&types, "typedef int myint;\n").unwrap();
    let types = types.to_str().unwrap();
    for mode in ["reliable", "aggressive"] {
        let of = |extra: &[&str]| {
            let (out, err, ok) = run(&[&["decompile", &fixture, "sub_4010b0", "--mode", mode], extra].concat());
            assert!(ok && !err.contains("rejected"), "{mode} {extra:?}:\n{err}");
            out
        };
        let plain = of(&[]);
        assert!(plain.contains("v1 = sub_401020(2,dat_403020);"), "{mode}:\n{plain}");
        for directive in [
            &["--assert", "name v1 total"][..],
            &["--assert", "readonly 0x401000+16"],
            &["--assert", "comment 0x4010b0 begins"],
            &["--types", types],
            &["--types", types, "--assert", "name v1 total"],
        ] {
            let text = of(directive);
            let document: serde_json::Value = serde_json::from_str(&of(&[directive, &["--json"]].concat())).unwrap();
            let record = document.get("functions").map_or(&document, |functions| &functions[0]);
            assert_eq!(text.trim(), record["code"].as_str().unwrap().trim(), "{mode} {directive:?}");
            let named = if directive.contains(&"name v1 total") { "total" } else { "v1" };
            for call in ["sub_401010(sub_401000(5,3))", &format!("{named} = sub_401020(2,dat_403020);")] {
                assert!(text.contains(call), "{mode} {directive:?}: {call}:\n{text}");
            }
            assert_eq!(text.matches("/* begins */").count(), usize::from(directive.contains(&"comment 0x4010b0 begins")));
        }
    }
    let (_, err, _) = run(&["decompile", &fixture, "sub_4010b0", "--assert", "name v99 total"]);
    assert!(err.contains("No symbol named: v99"), "{err}");
}
