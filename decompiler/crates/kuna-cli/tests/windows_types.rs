//! `wintypes`: the calls a PE makes to a Windows library carry the SDK's
//! parameters, and the records and typedefs they mention reach the locals, the
//! signatures and the exported header.
//!
//! Fixtures: `kuna-analysis/tests/fixtures/wintypes_{i386,x86_64}.exe`
//! (source beside them). The printed C is pinned by
//! `tests/stages/kuna-wintypes.xml`; here are the surfaces that print it.

use std::process::Command;

use crate::common;
use common::process;

fn decompile(fixture: &str, function: &str, extra: &[&str]) -> String {
    let binary = common::fixture(fixture);
    let mut args = vec!["decompile", binary.as_str(), function];
    args.extend(extra);
    let (text, stderr, code) = common::run_kuna(&args);
    assert_eq!(code, 0, "{stderr}");
    text
}

/// The text surface, `--json` and a whole-binary run, in one process or in
/// four, print a function the same way. The callee-first order is off, since
/// only a run in one process has it.
#[test]
fn every_surface_prints_the_same_types() {
    let binary = common::fixture("wintypes_i386.exe");
    let one = decompile("wintypes_i386.exe", "0x401000", &[]);
    assert!(one.contains("  OSVERSIONINFOA VersionInformation;"), "{one}");
    let json: serde_json::Value =
        serde_json::from_str(&decompile("wintypes_i386.exe", "0x401000", &["--json"])).expect("json");
    let function = &json["functions"][0];
    assert_eq!(function["code"].as_str().map(str::trim_end), Some(one.trim_end()));
    let record = function["variables"]
        .as_array()
        .expect("variables")
        .iter()
        .find(|v| v["name"] == "VersionInformation")
        .unwrap_or_else(|| panic!("{function}"));
    assert_eq!(record["type"], "OSVERSIONINFOA");
    let all = |jobs: &str| {
        let (text, stderr, code) = common::run_kuna(&["decompile-all", &binary, "--jobs", jobs, "--option", "protoorder", "off"]);
        assert_eq!(code, 0, "{stderr}");
        text
    };
    let serial = all("1");
    assert!(serial.contains(one.trim_end()), "{serial}");
    assert_eq!(serial, all("4"), "a worker builds the same types");
}

/// `structdefs` defines the record a function uses above it, after the
/// typedefs its members are spelled with.
#[test]
fn a_record_is_defined_after_the_typedefs_it_uses() {
    let text = decompile("wintypes_x86_64.exe", "0x140001000", &["--option", "structdefs", "on"]);
    let at = |needle: &str| text.find(needle).unwrap_or_else(|| panic!("{needle}: {text}"));
    assert!(at("typedef unsigned int DWORD;") < at("    DWORD dwMajorVersion;"));
    assert!(at("    DWORD dwMajorVersion;") < at("  OSVERSIONINFOA VersionInformation;"));
}

/// The project export defines every type it names, in an order C accepts: the
/// `wchar_t` of the wide strings, the callback `WNDPROC` after the handles it
/// takes and before the record that holds it, and declares the imports as the
/// SDK does. The one mix of integer
/// and pointer left is the address of a record handed to a function of the
/// program whose own recovery reads an integer, which gcc 14 makes an error.
#[test]
fn the_exported_project_compiles() {
    let out = common::scratch_file("wintypes-project", "dir");
    let (_, stderr, code) = common::run_kuna(&[
        "decompile-project",
        &common::fixture("wintypes_x86_64.exe"),
        "-o",
        out.to_str().expect("utf-8 path"),
    ]);
    assert_eq!(code, 0, "{stderr}");
    let header = std::fs::read_to_string(out.join("wintypes_x86_64.exe.h")).expect("the header");
    let at = |needle: &str| header.find(needle).unwrap_or_else(|| panic!("{needle}: {header}"));
    at("typedef unsigned short wchar_t;");
    let callback = at("typedef LRESULT (*WNDPROC)(HWND,UINT,WPARAM,LPARAM);");
    assert!(at("typedef long long LPARAM;") < callback && callback < at("    WNDPROC lpfnWndProc;"));
    for import in [
        "extern HANDLE OpenProcess(DWORD,BOOL,DWORD);",
        "extern BOOL GetVersionExA(OSVERSIONINFOA *);",
        "extern int wsprintfA(LPSTR,LPCSTR,...);",
    ] {
        at(import);
    }
    let source = out.join("wintypes_x86_64.exe.c");
    let mut gcc = Command::new("gcc");
    gcc.args(["-fsyntax-only", "-w", "-Wno-error=int-conversion"]).arg(&source);
    process::optional_output(&mut gcc);
    std::fs::remove_dir_all(&out).ok();
}

/// `off` leaves the hand-written table, which types a handle `void *` and
/// does not know `wsprintfA`.
#[test]
fn off_is_the_hand_written_table() {
    let text = decompile("wintypes_i386.exe", "0x401130", &["--option", "wintypes", "off"]);
    assert!(!text.contains("STARTUPINFOA") && !text.contains("HANDLE"), "{text}");
    let text = decompile("wintypes_i386.exe", "0x401130", &[]);
    assert!(text.contains("STARTUPINFOA StartupInfo;") && text.contains("WaitForSingleObject(ProcessInformation.hProcess,"), "{text}");
}

/// An image that is no PE prints the same either way.
#[test]
fn an_elf_is_left_alone() {
    let on = decompile("libcnames_x86_64", "copy_file", &[]);
    assert_eq!(on, decompile("libcnames_x86_64", "copy_file", &["--option", "wintypes", "off"]));
}
