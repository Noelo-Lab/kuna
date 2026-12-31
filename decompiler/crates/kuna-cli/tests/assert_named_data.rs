use crate::common;
use kuna_base::address::Address;
use kuna_console::{assertions, assertsyntax, engine};
use kuna_decomp::varnode::varnode_flags;
use std::rc::Rc;

// AVR lds r24, 0x181; ret. `mem` is byte-addressed; `code` is word-addressed.
const IMAGE: &str = r#"<binaryimage arch="avr8:LE:16:default:gcc">
<bytechunk space="code" offset="0x20">809181010895</bytechunk>
<bytechunk space="mem" offset="0x181">0000</bytechunk>
<symbol space="code" offset="0x20" name="read_sample"/>
</binaryimage>"#;

fn image() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("read_sample.xml");
    std::fs::write(&path, IMAGE).unwrap();
    (dir, path)
}

#[test]
fn explicit_spaces_use_their_own_address_units() {
    let (_dir, path) = image();
    let prog_roots = [common::repo_root().join("specs").to_str().unwrap().to_owned()];
    let mut prog = engine::bootstrap_from_file(path.to_str().unwrap(), "", &prog_roots).unwrap();
    let directives = [
        "data 0x181 unsigned char original_default",
        "data [code,181] unsigned char word_addressed",
        "data [mem,0x181] volatile unsigned short memory_mapped",
    ];
    prog.set_assertions(directives.map(|spec| assertsyntax::parse_directive(spec).unwrap()).into());
    assertions::apply_program_scoped(&mut prog);
    let outcomes = prog.assertion_outcomes();
    assert_eq!(outcomes.len(), directives.len());
    assert!(outcomes.iter().all(|row| row.status == "applied"), "{outcomes:?}");

    let arch = prog.arch();
    let db = &arch.symboltab;
    let scope = db.get_global_scope().unwrap();
    for (space_name, byte_offset, name, size) in [
        ("code", 0x181, "original_default", 1),
        ("code", 0x302, "word_addressed", 1),
        ("mem", 0x181, "memory_mapped", 2),
    ] {
        let space = arch.manage().get_space_by_name(space_name).unwrap();
        let rows = db.scope_space_symbol_specs(scope, space.get_index() as usize);
        let (_, ty, addr, _) = rows.iter().find(|(label, ..)| label == name).expect(name);
        assert_eq!(*addr, Address::new(Rc::clone(space), byte_offset));
        assert_eq!(ty.get_size(), size);
    }

    let mem = arch.manage().get_space_by_name("mem").unwrap();
    let code = arch.manage().get_space_by_name("code").unwrap();
    let volatile_at = |space, offset| {
        db.get_property(&Address::new(Rc::clone(space), offset)) & varnode_flags::volatil != 0
    };
    assert!(volatile_at(mem, 0x181));
    assert!(volatile_at(mem, 0x182));
    assert!(!volatile_at(mem, 0x183));
    assert!(!volatile_at(code, 0x181));
    assert!(!volatile_at(code, 0x302));
}

#[test]
fn named_data_renders_and_rejects_unknown_spaces_in_both_cli_paths() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("read_sample.bin");
    std::fs::write(&path, [0x80, 0x91, 0x81, 0x01, 0x08, 0x95]).unwrap();
    for format in [&[][..], &["--json"][..]] {
        let mut args = vec![
            "decompile", path.to_str().unwrap(), "0x10", "--addr", "--assert-strict",
            "--raw-image", "--target", "avr8:LE:16:default:gcc", "--base", "0x10",
        ];
        args.extend_from_slice(format);
        let mut valid = args.clone();
        valid.extend([
            "--assert", "data 0x181 unsigned char in_default_space",
            "--assert", "data [mem,0x181] unsigned char named_sample",
        ]);
        let (stdout, stderr, code) = common::run_kuna(&valid);
        assert_eq!(code, 0, "{stdout}\n{stderr}");
        let body = if format.is_empty() {
            stdout
        } else {
            serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["functions"][0]["code"]
                .as_str().unwrap().to_owned()
        };
        assert!(body.contains("named_sample"), "{body}");
        assert!(!body.contains("in_default_space"), "{body}");

        for (assertion, detail) in [
            (
                "data [MEM,0x181] unsigned char misplaced",
                "unknown processor space \"MEM\" (this target has: OTHER, code, register, mem, codebyte)",
            ),
            ("data [code,0x10000] unsigned char misplaced", "address 0x10000 is outside space \"code\""),
        ] {
            let mut invalid = args.clone();
            invalid.extend(["--assert", assertion]);
            let (stdout, stderr, code) = common::run_kuna(&invalid);
            assert_eq!(code, 1, "{stdout}\n{stderr}");
            assert!(stderr.contains(detail), "{stderr}");
        }
    }
}

/// The callee may read a register declared as data, whatever becomes of the value: the
/// assignment before the call stays. After the call the register is what the callee's
/// body proves, its result, or unknown.
#[test]
fn a_call_observes_a_declared_register() {
    const R12: &str = "data [register,0xa0] unsigned long state";
    const R10: &str = "data [register,0x90] unsigned long state";
    const RAX: &str = "data [register,0x0] unsigned long state";
    // xor r,r / mov [0x3000],r / mov r,5
    let r12: [&[u8]; 3] = [b"\x45\x31\xe4", b"\x4c\x89\x24\x25\x00\x30\x00\x00", b"\x41\xbc\x05\0\0\0"];
    let r10: [&[u8]; 3] = [b"\x45\x31\xd2", b"\x4c\x89\x14\x25\x00\x30\x00\x00", b"\x41\xba\x05\0\0\0"];
    let rax: [&[u8]; 3] = [b"\x31\xc0", b"\x48\x89\x04\x25\x00\x30\x00\x00", b"\xb8\x05\0\0\0"];
    let unknown = ["state = 0;", "other();", "dat_3000 = state;", "state = 5;"];
    type Case<'a> = (&'a str, [&'a [u8]; 3], &'a [u8], Option<&'a str>, &'a [&'a str]);
    let cases: [Case; 7] = [
        // inc r12; ret
        ("sets", r12, b"\x49\xff\xc4\xc3", Some(R12), &unknown),
        // mov [0x2000],r12; ret
        ("reads", r12, b"\x4c\x89\x24\x25\x00\x20\x00\x00\xc3", Some(R12), &unknown),
        // push r12; inc r12; mov [0x2000],r12; pop r12; ret
        ("restores", r12, b"\x41\x54\x49\xff\xc4\x4c\x89\x24\x25\x00\x20\x00\x00\x41\x5c\xc3", Some(R12), &unknown),
        // mov [0x2000],r10; ret: the convention lets a call destroy r10
        ("reads a scratch register", r10, b"\x4c\x89\x14\x25\x00\x20\x00\x00\xc3", Some(R10), &unknown),
        // mov [0x2000],rax; mov eax,7; ret
        (
            "reads, then returns a value there", rax, b"\x48\x89\x04\x25\x00\x20\x00\x00\xb8\x07\0\0\0\xc3", Some(RAX),
            &["state = 0;", "state = other();", "dat_3000 = state;", "state = 5;", "return state;"],
        ),
        // mov [0x2000],rax; ret: its body proves the value unchanged after the call
        (
            "reads, proven to leave it alone", rax, b"\x48\x89\x04\x25\x00\x20\x00\x00\xc3", Some(RAX),
            &["state = 0;", "other();", "dat_3000 = 0;", "state = 5;", "return state;"],
        ),
        ("undeclared", r12, b"\x49\xff\xc4\xc3", None, &["other();", "dat_3000 = 0;"]),
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("calls.bin");
    for (what, [zero, store, five], callee, data, expected) in cases {
        let call = [&b"\xe8"[..], &(0x40 - zero.len() as i32 - 5).to_le_bytes()].concat();
        let mut code = [zero, &call, store, five, b"\xc3"].concat();
        let worker = format!("0x1000-{:#x}=worker", 0x1000 + code.len());
        code.resize(0x40, 0xcc);
        code.extend(callee);
        let other = format!("0x1040-{:#x}=other", 0x1000 + code.len());
        std::fs::write(&path, code).unwrap();
        let mut args = vec![
            "decompile", path.to_str().unwrap(), "0x1000", "--raw-image", "--target", "x86:LE:64:default:gcc",
            "--base", "0x1000", "--define-function", worker.as_str(), "--define-function", other.as_str(),
        ];
        args.extend(data.iter().flat_map(|spec| ["--assert", spec]));
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "{what}: {err}");
        let body: Vec<&str> = text.lines().map(str::trim).filter(|line| line.ends_with(';')).collect();
        assert_eq!(body, expected, "{what}: {text}");
    }
}

/// A callee may set the register behind a return it can skip.
#[test]
fn a_write_behind_a_conditional_return_reaches_a_declared_register() {
    // allocframe / r16 = #0 / call 0x1040 / r2 = #0x3000 / memw(r2) = r16 / dealloc_return
    let worker: [u32; 6] = [0xa09d_c000, 0x7800_c010, 0x5a00_c01c, 0x7818_c002, 0xa182_d000, 0x961e_c01e];
    // p0 = cmp.eq(r0,#0) / if (p0) jumpr:nt r31 / r16 = #5, or r1 = #5 / jumpr r31
    let callee = |set: u32| [0x7500_c000, 0x535f_c000, set, 0x529f_c000];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skipped.bin");
    for (set, after) in [(0x7800_c0b0, "dat_3000 = state;"), (0x7800_c0a1, "dat_3000 = 0;")] {
        let mut code: Vec<u8> = worker.iter().flat_map(|w| w.to_le_bytes()).collect();
        code.resize(0x40, 0);
        code.extend(callee(set).iter().flat_map(|w| w.to_le_bytes()));
        std::fs::write(&path, code).unwrap();
        let (text, err, rc) = common::run_kuna(&[
            "decompile", path.to_str().unwrap(), "0x1000", "--raw-image", "--target", "Hexagon:LE:32:default",
            "--base", "0x1000", "--define-function", "0x1000-0x1018=worker", "--define-function",
            "0x1040-0x1050=other", "--assert", "data [register,0x40] unsigned int state",
        ]);
        assert_eq!(rc, 0, "{err}");
        let body: Vec<&str> = text.lines().map(str::trim).filter(|line| line.ends_with(';')).collect();
        assert_eq!(body, ["state = 0;", "other(a0);", after], "{text}");
    }
}
