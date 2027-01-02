//! A directive qualified with a function (`<func>::`) that the program does not have.

use crate::common;

/// `first`: `mov rax,r12; ret`. `second`: `mov eax,edi; ret`.
const CODE: &[u8] = b"\x4c\x89\xe0\xc3\x89\xf8\xc3";

/// The run's standard error, its exit status under `--assert-strict`, and the status of
/// the last directive.
fn run(command: &[&str], specs: &[&str]) -> (String, i32, String) {
    let file = common::scratch_file("assert-function-names", "bin");
    std::fs::write(&file, CODE).unwrap();
    let mut args = vec![command[0], file.to_str().unwrap()];
    args.extend(&command[1..]);
    args.extend(["--raw-image", "--target", "x86:LE:64:default:gcc", "--base", "0x1000", "--json", "--assert-strict"]);
    args.extend(["--define-function", "0x1000-0x1004", "--define-function", "0x1004-0x1007=second"]);
    args.extend(specs.iter().flat_map(|spec| ["--assert", spec]));
    let (stdout, stderr, status) = common::run_kuna(&args);
    std::fs::remove_file(file).unwrap();
    let json: serde_json::Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}\n{stderr}"));
    let last = json["assertions"].as_array().unwrap().last().unwrap()["status"].as_str().unwrap().to_string();
    (stderr, status, last)
}

const SURFACES: [&[&str]; 2] = [&["decompile", "0x1004"], &["decompile-all", "--entry", "0x1000", "--entry", "0x1004"]];

#[test]
fn a_directive_for_a_function_the_program_does_not_have_is_rejected() {
    for command in SURFACES {
        for spec in [
            "param worker::0 R12 long n", "return worker::RAX long", "name worker::v1 n", "type worker::v1 long",
            "isolate worker::v1", "comment worker::0x1000 text", "flow worker::0x1000 return",
        ] {
            let (stderr, status, last) = run(command, &[spec]);
            assert_eq!((status, &*last), (1, "rejected"), "{command:?} {spec}: {stderr}");
            assert!(stderr.contains("no function is named \"worker\""), "{command:?} {spec}: {stderr}");
        }
    }
}

/// `prototype 0x1000 long worker(long n)` gives the signature and no name.
#[test]
fn the_name_in_a_declaration_is_explained_and_a_function_directive_gives_it() {
    let declaration = "prototype 0x1000 long worker(long n)";
    let parameter = "param worker::0 R12 long n";
    for command in SURFACES {
        let (stderr, status, _) = run(command, &[declaration, parameter]);
        assert_eq!(status, 1, "{command:?}: {stderr}");
        assert!(stderr.contains("`function 0x1000=worker` does"), "{command:?}: {stderr}");
        let (stderr, status, last) = run(command, &["function 0x1000=worker", declaration, parameter]);
        assert_eq!((status, &*last), (0, "applied"), "{command:?}: {stderr}");
    }
}

#[test]
fn a_directive_for_a_function_outside_the_run_is_no_error() {
    let name = "comment sub_1000::0x1000 text";
    let (stderr, status, last) = run(&["decompile-all", "--addr", "0x1004"], &[name]);
    assert_eq!((status, &*last), (0, "skipped"), "{stderr}");
    let (stderr, status, last) = run(SURFACES[1], &[name]);
    assert_eq!((status, &*last), (0, "applied"), "{stderr}");
}
