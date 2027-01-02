//! `--assert 'keeps <func> <register>...'`: a value lives in the register across
//! calls of a function whose code cannot show that it leaves the register alone.

use crate::common;

/// `mov rdx,rdi; call 0x1010; lea rax,[rdx+1]; ret`, at 0x1010
/// `mov rax,[0x2000]; call rax; ret`.
const PROGRAM: &[u8] = b"\x48\x89\xfa\xe8\x08\0\0\0\x48\x8d\x42\x01\xc3\x90\x90\x90\
\x48\x8b\x04\x25\0\x20\0\0\xff\xd0\xc3";

fn run(asserts: &[&str]) -> (String, String, i32) {
    case(PROGRAM, asserts)
}

fn case(bytes: &[u8], asserts: &[&str]) -> (String, String, i32) {
    let file = common::scratch_file("keeps", "bin");
    std::fs::write(&file, bytes).unwrap();
    let mut args = vec![
        "decompile", file.to_str().unwrap(), "0x1000", "--addr", "--raw-image",
        "--target", "x86:LE:64:default:gcc", "--base", "0x1000", "--assert-strict",
    ];
    args.extend(asserts.iter().flat_map(|spec| ["--assert", spec]));
    let out = common::run_kuna(&args);
    std::fs::remove_file(file).unwrap();
    out
}

#[test]
fn a_kept_register_carries_the_value_and_is_told_once() {
    let (c, err, status) = run(&["keeps 0x1010 rdx", "keeps 0x1010 RDX rcx"]);
    assert_eq!(status, 0, "{err}");
    assert!(!c.contains("// rdx") && c.contains("a0 + 1"), "{c}");
    assert_eq!(c.matches("0x1010 returns with").count(), 1, "{c}");
    assert!(c.starts_with("/* Stated by --assert, not found in the program:\n"), "{c}");
    let (c, _, _) = run(&[]);
    assert!(c.contains("// rdx") && !c.contains("Stated by"), "{c}");
}

#[test]
fn a_pointer_call_preserves_only_the_stated_registers_at_that_site() {
    // mov rdx,rdi; call rsi; lea rax,[rdx+1]; ret. The other call is unreachable.
    let bytes = b"\x48\x89\xfa\xff\xd6\x48\x8d\x42\x01\xc3\xff\xd6\xc3";
    let (c, err, status) = case(bytes, &["keeps @0x1003 rdx", "callproto 0x1003 void hook(void)"]);
    assert_eq!(status, 0, "{err}");
    assert!(c.contains("a0 + 1") && c.contains("the call at 0x1003 preserves rdx"), "{c}");
    for near in ["keeps @0x1003 edx", "keeps @0x100a rdx"] {
        let (c, err, status) = case(bytes, &[near, "callproto 0x1003 void hook(void)"]);
        assert_eq!(status, 0, "{err}");
        assert!(!c.contains("a0 + 1"), "{c}");
    }
}

#[test]
fn a_function_or_register_that_does_not_exist_is_rejected() {
    for (directive, why) in [
        ("keeps nobody rdx", "nobody"),
        ("keeps @0x1003 rdx", "single indirect call"),
        ("keeps @0x1000 rdx", "single indirect call"),
        ("keeps @0xzz rdx", "hexadecimal"),
        ("keeps 0x1010 rdx rfoo", "rfoo"),
        ("keeps 0x1010 rsp", "stack pointer"),
        ("keeps 0x1010", "one or more registers"),
    ] {
        let (_, err, status) = run(&[directive]);
        assert!(status != 0 && err.contains(why), "{directive}: {status} {err}");
    }
}
