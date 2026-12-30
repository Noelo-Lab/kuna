//! `--assert 'entry-register <func> <register> <value>'`: the value reaches the
//! function it names, and no other.

use crate::common;

const X64: &str = "x86:LE:64:default:gcc";

/// At 0x1000 `mov rax,r12; add rax,rdi; ret`, at 0x1010 a caller that keeps its
/// own second argument in r12 over a call to it, at 0x1020 the first body again.
const PROGRAM: &[u8] = b"\x4c\x89\xe0\x48\x01\xf8\xc3\xcc\xcc\xcc\xcc\xcc\xcc\xcc\xcc\xcc\
\x41\x54\x49\x89\xf4\xe8\xe6\xff\xff\xff\x4c\x01\xe0\x41\x5c\xc3\
\x4c\x89\xe0\x48\x01\xf8\xc3";

const FUNCTIONS: [&str; 8] = [
    "--entry", "0x1000", "--define-function", "0x1000-0x1007=worker",
    "--define-function", "0x1010-0x1020=caller", "--define-function", "0x1020-0x1027=twin",
];

fn run(command: &str, target: &str, code: &[u8], args: &[&str]) -> (String, String, i32) {
    let file = common::scratch_file("entry-register", "bin");
    std::fs::write(&file, code).unwrap();
    let mut argv = vec![command, file.to_str().unwrap(), "--raw-image", "--target", target, "--base", "0x1000"];
    argv.extend(args);
    let out = common::run_kuna(&argv);
    std::fs::remove_file(file).unwrap();
    out
}

/// The project's C with its header, and what the export said on stderr.
fn project(asserts: &[&str]) -> (String, String) {
    let dir = tempfile::tempdir().unwrap();
    let mut args = FUNCTIONS.to_vec();
    args.extend(["-o", dir.path().to_str().unwrap(), "--assert-strict"]);
    args.extend(asserts.iter().flat_map(|spec| ["--assert", spec]));
    let (_, stderr, status) = run("decompile-project", X64, PROGRAM, &args);
    assert_eq!(status, 0, "{stderr}");
    let mut text = String::new();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "c" || ext == "h") {
            text += &std::fs::read_to_string(path).unwrap();
        }
    }
    (text, stderr)
}

/// The text of `name`'s definition.
fn body<'c>(c: &'c str, name: &str) -> &'c str {
    let (at, _) = c.match_indices(&format!("{name}("))
        .find(|(at, _)| c[*at..].lines().nth(1).is_some_and(|line| line == "{"))
        .unwrap_or_else(|| panic!("no {name}: {c}"));
    &c[at..at + c[at..].find("\n}").unwrap()]
}

#[test]
fn a_project_gives_the_value_to_one_function_only() {
    let (plain, _) = project(&[]);
    let (stated, stderr) = project(&["entry-register worker R12 0x123456789abc"]);
    assert!(!plain.contains("0x123456789abc"), "{plain}");
    assert!(body(&stated, "worker").contains("0x123456789abc"), "{stated}");
    assert_eq!(stated.matches("0x123456789abc").count(), 1, "{stated}");
    for name in ["caller", "twin"] {
        assert_eq!(body(&plain, name), body(&stated, name));
    }
    assert!(!stderr.contains("state its prototype"), "{stderr}");
}

/// With r12 zero the body returns before it reads its parameter, which a call
/// from another function still passes.
#[test]
fn a_signature_the_calls_do_not_share_is_reported() {
    // test r12,r12; je 1f; mov rax,rdi; ret; 1: mov eax,1; ret, then a caller.
    let code = b"\x4d\x85\xe4\x74\x04\x48\x89\xf8\xc3\xb8\x01\x00\x00\x00\xc3\xcc\
\xe8\xeb\xff\xff\xff\x48\x01\xf0\xc3";
    let declare = ["--entry", "0x1000", "--define-function", "0x1000-0x100f=worker", "--define-function", "0x1010-0x1019=caller"];
    for (prototype, warned) in [(None, true), (Some("prototype worker long worker(long n)"), false)] {
        let mut args = declare.to_vec();
        args.extend(["--assert", "entry-register worker R12 0"]);
        args.extend(prototype.iter().flat_map(|spec| ["--assert", spec]));
        let (stdout, stderr, status) = run("decompile-all", X64, code, &args);
        assert_eq!(status, 0, "{stderr}");
        assert_eq!(stderr.contains("state its prototype"), warned, "{stderr}\n{stdout}");
    }
}

#[test]
fn an_argument_register_keeps_the_stated_parameter_and_its_calls() {
    // Either directive may name the function by its entry address.
    for (register, prototype) in [("0x1000", "worker"), ("worker", "0x1000"), ("worker", "worker")] {
        let (c, stderr) = project(&[
            &format!("entry-register {register} RDI 5"),
            &format!("prototype {prototype} long worker(long count)"),
        ]);
        assert!(body(&c, "worker").starts_with("worker(long count)"), "{c}");
        assert!(body(&c, "worker").contains("+ 5"), "{c}");
        assert!(body(&c, "caller").contains("worker(a0)"), "{c}");
        assert!(!stderr.contains("state its prototype"), "{stderr}");
    }
}

#[test]
fn a_value_that_cannot_hold_is_rejected_with_the_reason() {
    for (spec, reason) in [
        ("entry-register worker RDI 5", "state the prototype"),
        ("entry-register worker RSP 0", "stack pointer"),
        ("entry-register worker XMM0 0", "name its parts"),
        ("entry-register worker R12D 0x100000000", "does not fit"),
        ("entry-register worker NOPE 0", "no register"),
        ("entry-register missing R12 0", "no function is named"),
        ("entry-register 0x1003 R12 0", "no function starts"),
    ] {
        for (command, select) in [("decompile", &["0x1000", "--addr"][..]), ("decompile-all", &[])] {
            let mut args = select.to_vec();
            args.extend(&FUNCTIONS[if select.is_empty() { 0 } else { 2 }..]);
            args.extend(["--assert", spec, "--assert-strict"]);
            let file = common::scratch_file("entry-register-refused", "bin");
            std::fs::write(&file, PROGRAM).unwrap();
            let mut argv = vec![command, file.to_str().unwrap()];
            argv.extend(args);
            argv.extend(["--raw-image", "--target", X64, "--base", "0x1000"]);
            let (_, stderr, status) = common::run_kuna(&argv);
            std::fs::remove_file(file).unwrap();
            assert_eq!(status, 1, "{command} {spec}: {stderr}");
            assert!(stderr.contains(reason), "{command} {spec}: {stderr}");
        }
    }
}

#[test]
fn two_values_for_one_storage_conflict_and_a_repeat_does_not() {
    let both = |second: &str| {
        let mut args = FUNCTIONS.to_vec();
        args.extend(["--assert-strict", "--assert", "entry-register worker R12 7", "--assert", second]);
        run("decompile-all", X64, PROGRAM, &args)
    };
    let (_, stderr, status) = both("entry-register worker R12D 8");
    assert!(status == 1 && stderr.contains("already states a value"), "{stderr}");
    assert_eq!(both("entry-register worker r12 0x7").2, 0);
    assert_eq!(both("entry-register twin R12 8").2, 0);
}

#[test]
fn an_entry_at_the_last_address_is_rejected() {
    let args = [
        "--entry", "0x1000", "--define-function", "0xffffffffffffffff=last",
        "--assert", "entry-register last R12 0", "--assert-strict",
    ];
    let (_, stderr, status) = run("decompile-all", X64, PROGRAM, &args);
    assert!(status == 1 && stderr.contains("last address"), "{stderr}");
}

fn one(target: &str, code: &[u8], asserts: &[&str]) -> [String; 2] {
    ["text", "json"].map(|form| {
        let file = common::scratch_file("entry-register-one", "bin");
        std::fs::write(&file, code).unwrap();
        let mut argv = vec!["decompile", file.to_str().unwrap(), "0x1000", "--addr"];
        argv.extend(["--raw-image", "--target", target, "--base", "0x1000", "--assert-strict"]);
        argv.extend(asserts.iter().flat_map(|spec| ["--assert", spec]));
        if form == "json" {
            argv.push("--json");
        }
        let (stdout, stderr, status) = common::run_kuna(&argv);
        std::fs::remove_file(file).unwrap();
        assert_eq!(status, 0, "{stderr}");
        if form == "text" {
            return stdout;
        }
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        document["functions"][0]["code"].as_str().unwrap().to_owned()
    })
}

/// `movsb; mov rax,rdi; ret`: the specification tracks DF as 0.
#[test]
fn a_stated_value_replaces_the_specifications_default() {
    let code = b"\xa4\x48\x89\xf8\xc3";
    for c in one(X64, code, &[]) {
        assert!(c.contains("&a0[1]"), "{c}");
    }
    for c in one(X64, code, &["entry-register 0x1000 DF 1"]) {
        assert!(!c.contains("&a0[1]") && c.contains("-1"), "{c}");
    }
}

/// `add r3,r3,r14; blr`, big-endian.
#[test]
fn a_big_endian_target_reads_the_stated_value() {
    let code = b"\x7c\x63\x72\x14\x4e\x80\x00\x20";
    for c in one("PowerPC:BE:32:default", code, &["entry-register 0x1000 r14 0x12345"]) {
        assert!(c.contains("0x12345"), "{c}");
    }
}

/// r12 is a variable the program shares. The stated value is no assignment to
/// it, and the function's own write of the same value still is one.
#[test]
fn a_shared_register_is_not_assigned_the_value_it_already_holds() {
    let asserts = ["data [register,0xa0] unsigned long state", "entry-register 0x1000 R12 0x12345"];
    // add rdi,r12; mov rax,rdi; ret
    for c in one(X64, b"\x4c\x01\xe7\x48\x89\xf8\xc3", &asserts) {
        assert!(c.contains("0x12345") && !c.contains("state ="), "{c}");
    }
    // mov r12,0x12345; mov rax,rdi; ret
    for c in one(X64, b"\x49\xc7\xc4\x45\x23\x01\x00\x48\x89\xf8\xc3", &asserts) {
        assert!(c.contains("state = 0x12345;"), "{c}");
    }
}
