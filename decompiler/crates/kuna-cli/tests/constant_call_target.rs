//! A call to a constant address compiles and calls what the binary calls.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use crate::common;
use common::process;
use crate::common::process::Capped;
use std::process::Command;

/// ```text
/// store:  sub rsp,8; mov edi,5; mov eax,0x20000010; call rax; add rsp,8; ret
/// triple: sub rsp,8; mov edi,5; mov eax,0x20000000; call rax; add rsp,8; add eax,1; ret
/// fwd:    sub rsp,8; mov eax,0x20000000; call rax; add rsp,8; add eax,1; ret
/// part:   sub rsp,8; add edi,1; mov eax,0x20000000; call rax; add rsp,8; ret
/// ```
const CODE: [&str; 4] = [
    "4883ec08bf05000000b810000020ffd04883c408c3", "4883ec08bf05000000b800000020ffd04883c40883c001c3",
    "4883ec08b800000020ffd04883c40883c001c3", "4883ec0883c701b800000020ffd04883c408c3",
];

/// At 0x20000000 `lea eax,[rdi+rdi*2]; ret`, at 0x20000010
/// `mov dword ptr [0x20000100],edi; ret`.
const MAIN: &str = r#"
#define _GNU_SOURCE
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
int main(void) {
  char *p = mmap((void *)0x20000000, 4096, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
  if (p == MAP_FAILED) return 2;
  memcpy(p, "\x8d\x04\x7f\xc3", 4);
  memcpy(p + 0x10, "\x89\x3c\x25\x00\x01\x00\x20\xc3", 8);
  sub_100000();
  printf("%d %d\n", *(int *)(p + 0x100), sub_100020());
  return 0;
}
"#;

#[test]
fn a_call_to_a_constant_address_has_the_type_the_call_states() {
    let mut image = Vec::new();
    for function in CODE {
        image.extend((0..function.len()).step_by(2).map(|i| u8::from_str_radix(&function[i..i + 2], 16).unwrap()));
        image.resize(image.len().next_multiple_of(32), 0x90);
    }
    let bin = common::scratch_file("constant-call", "bin");
    std::fs::write(&bin, image).unwrap();
    let run = |extra: &[&str]| {
        let mut args = vec![
            "decompile-all", bin.to_str().unwrap(), "--raw-image", "--base", "0x100000", "--target",
            "x86:LE:64:default:gcc", "--entry", "0x100000", "--entry", "0x100020",
            "--entry", "0x100040", "--entry", "0x100060",
        ];
        args.extend(extra);
        let (printed, stderr, code) = common::run_kuna(&args);
        assert_eq!(code, 0, "{stderr}");
        printed
    };
    assert!(run(&["--option", "calltargettype", "off"]).contains("(*(void *)0x20000000)(5)"));
    let declared = ["--assert-strict", "--assert", "prototype 0x100000 void sub_100000(void)",
        "--assert", "prototype 0x100020 int sub_100020(void)"];
    let open = run(&[]);
    assert!(open.matches("(*(void *)0x20000000)(5)").count() == 1, "rsi may still be the caller's: {open}");
    let printed = run(&declared);
    // `int fwd(int n) { return target(n) + 1; }` names no register, and
    // `int part(int a, int b) { return target(a + 1); }` leaves b in rsi.
    assert!(printed.contains("(*(void *)0x20000000)()"), "{printed}");
    assert_eq!(printed.matches("(*(void *)0x20000000)(").count(), 2, "{printed}");
    let printed = printed.split("// Function: ").filter(|f| !f.starts_with("sub_100040") && !f.starts_with("sub_100060"))
        .map(|f| format!("\n// {f}")).collect::<String>();
    assert!(printed.contains("(*(int (*)(unsigned long))0x20000000)(5) + 1"), "{printed}");
    let (src, exe) = (common::scratch_file("constant-call", "c"), common::scratch_file("constant-call", "exe"));
    std::fs::write(&src, format!("{printed}{MAIN}")).unwrap();
    for cc in ["gcc", "clang"] {
        if process::optional_output(Command::new(cc).arg("--version")).is_none() {
            continue;
        }
        for level in ["-O0", "-O2"] {
            let out = Command::new(cc)
                .args(["-std=gnu11", "-w", level, "-o"])
                .arg(&exe)
                .arg(&src)
                .capped_output()
                .expect("spawn the C compiler");
            assert!(out.status.success(), "{cc} {level}: {}\n{printed}", String::from_utf8_lossy(&out.stderr));
            let ran = process::required_output(&mut Command::new(&exe));
            assert_eq!(String::from_utf8_lossy(&ran.stdout), "5 16\n", "{cc} {level}\n{printed}");
        }
    }
}
