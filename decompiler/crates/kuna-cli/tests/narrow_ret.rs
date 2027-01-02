use crate::common;
use crate::common::process;
use std::process::Command;
use crate::common::process::Capped;

const MAIN: &str = r#"
#include <stdio.h>
#include <stdint.h>
int main(void) {
  uint32_t xs[] = {0, 1, 0x7f, 0x80, 0xff, 0x17f, 0x7f7f, 0x8080, 0xffff, 0x2aab, 0x5555, 0x12345678, 0xfffffffe};
  unsigned long long h = 0;
  for (unsigned i = 0; i < sizeof xs / sizeof xs[0]; i++)
    for (unsigned j = 0; j < sizeof xs / sizeof xs[0]; j++) {
      uint32_t x = xs[i], y = xs[j];
      h = h * 31 + (uint32_t)larger_byte(x) + 7 * (uint32_t)halfword_pair(y) + 13 * (uint32_t)count_above(x, y)
          + 17 * (uint32_t)keeps_sign(x ^ y) + (uint32_t)keeps_width(y) + 3 * (uint32_t)returns_word(x)
          + 5 * (uint32_t)use_pick(x, y) + 11 * (uint32_t)either_half(x ^ (y << 1));
    }
  printf("%llu\n", h);
  return 0;
}
"#;

const WANT: &str = "3693803628968453501\n";

fn decompile(fixture: &str, option: &str) -> String {
    let bin = common::fixture(fixture);
    let (stdout, stderr, code) = common::run_kuna(&["decompile-all", &bin, "--option", "narrowret", option]);
    assert_eq!(code, 0, "kuna decompile-all {fixture} failed: {stderr}");
    stdout
}

/// The function bodies of a `decompile-all` listing, without its banners.
fn printed_c(listing: &str) -> String {
    listing
        .lines()
        .filter(|l| !l.starts_with("// Function: "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The callers of an AAPCS callee that returns a `uint8_t` or a `bool` read
/// r0 at full width; with the option on, the locals holding those results are
/// declared at the callee's width, and the sign-extended and word-wide
/// controls keep theirs, as do a truth value merged with a byte truncated from
/// a word (`pick` is no `bool`) and a byte merged with a sign-extended
/// half-word.  On x86-64 the 32-bit `whole` is declared `int`, so it states
/// nothing; its caller uses only `%eax` of the call and returns 32 bits.
#[test]
fn a_call_result_takes_the_width_its_callee_returns() {
    let on = decompile("narrowret_thumb_O2.o", "on");
    let off = decompile("narrowret_thumb_O2.o", "off");
    for (text, byte, flag) in [
        (&on, "unsigned char v1; // r5", "bool v1; // r6"),
        (&off, "unsigned int v1; // r5", "unsigned int v1; // r6"),
    ] {
        assert!(text.contains(&format!("int larger_byte(unsigned short a0)\n{{\n  {byte}\n")), "{text}");
        assert!(
            text.contains(&format!("int count_above(unsigned int a0,unsigned int a1)\n{{\n  {flag}\n")),
            "{text}"
        );
    }
    assert!(on.contains("return mix(v2 || v1,a0) + 1;"), "{on}");
    for text in [&on, &off] {
        assert!(
            text.contains("  v1 = signed_byte(a0);\n  v2 = signed_byte(a0 >> 8);"),
            "{text}"
        );
        assert!(text.contains("int keeps_sign("), "{text}");
        assert!(text.contains("unsigned char pick(unsigned int a0,unsigned int a1)"), "{text}");
        assert!(text.contains("unsigned int either_half(unsigned int a0)"), "{text}");
        assert!(!text.contains("(bool)"), "{text}");
    }
    for option in ["on", "off"] {
        let text = decompile("narrowret_gcc_O2_x86_64.o", option);
        assert!(text.contains("unsigned int returns_word(int a0)"), "{text}");
    }
}

/// The printed C computes what the source does with the option on and off.
#[test]
fn a_narrowed_call_result_round_trips_through_the_printed_c() {
    let compilers: Vec<&str> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the narrowret round trip requires a C compiler");
    for fixture in ["narrowret_thumb_O2.o", "narrowret_gcc_O2_x86_64.o"] {
        for option in ["on", "off"] {
            let printed = printed_c(&decompile(fixture, option));
            for cc in &compilers {
                let src = common::scratch_file("narrow-ret", "c");
                let exe = common::scratch_file("narrow-ret", "bin");
                std::fs::write(&src, format!("#include <stdbool.h>\n{printed}\n{MAIN}")).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-O2"])
                    .args(common::CC_GCC15_DEMOTE)
                    .args(["-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} rejected the printed C ({fixture}, option {option}):\n{}\n{printed}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = process::required_output(&mut Command::new(&exe));
                assert_eq!(
                    String::from_utf8_lossy(&run.stdout),
                    WANT,
                    "{cc} ({fixture}, option {option}):\n{printed}"
                );
            }
        }
    }
}

/// `load` returns 64 bits and its callers test `eax`. C compares the whole result, so the
/// call is cut to an `int` first. Nothing is cut where the callee
/// returns the low word zero- or sign-extended.
#[test]
fn a_test_of_the_low_word_does_not_see_the_upper_one() {
    #[rustfmt::skip]
    let code = [
        // load: mov rax,[rdi]; ret
        0x48, 0x8b, 0x07, 0xc3, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        // call load; test eax,eax; sete al; movzx eax,al; ret
        0xe8, 0xeb, 0xff, 0xff, 0xff, 0x85, 0xc0, 0x0f, 0x94, 0xc0, 0x0f, 0xb6, 0xc0, 0xc3, 0x90, 0x90,
        // call load; cmp eax,5; sete al; movzx eax,al; ret
        0xe8, 0xdb, 0xff, 0xff, 0xff, 0x83, 0xf8, 0x05, 0x0f, 0x94, 0xc0, 0x0f, 0xb6, 0xc0, 0xc3, 0x90,
        // top: mov rax,[rdi]; shr rax,40; ret
        0x48, 0x8b, 0x07, 0x48, 0xc1, 0xe8, 0x28, 0xc3, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        // call top; test eax,eax; sete al; movzx eax,al; ret
        0xe8, 0xeb, 0xff, 0xff, 0xff, 0x85, 0xc0, 0x0f, 0x94, 0xc0, 0x0f, 0xb6, 0xc0, 0xc3, 0x90, 0x90,
        // word: movsxd rax,dword ptr [rdi]; ret
        0x48, 0x63, 0x07, 0xc3, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        // call word; cmp eax,5; sete al; movzx eax,al; ret
        0xe8, 0xeb, 0xff, 0xff, 0xff, 0x83, 0xf8, 0x05, 0x0f, 0x94, 0xc0, 0x0f, 0xb6, 0xc0, 0xc3, 0x90,
        // mixed: test esi,esi; je 1f; mov rax,[rdi]; ret; 1: xor eax,eax; ret
        0x85, 0xf6, 0x74, 0x04, 0x48, 0x8b, 0x07, 0xc3, 0x31, 0xc0, 0xc3, 0x90, 0x90, 0x90, 0x90, 0x90,
        // call mixed; test eax,eax; sete al; movzx eax,al; ret
        0xe8, 0xeb, 0xff, 0xff, 0xff, 0x85, 0xc0, 0x0f, 0x94, 0xc0, 0x0f, 0xb6, 0xc0, 0xc3, 0x90, 0x90,
        // again: test esi,esi; je 1f; dec esi; call again; ret; 1: mov rax,[rdi]; ret
        0x85, 0xf6, 0x74, 0x08, 0xff, 0xce, 0xe8, 0xf5, 0xff, 0xff, 0xff, 0xc3, 0x48, 0x8b, 0x07, 0xc3,
        // call again; test eax,eax; sete al; movzx eax,al; ret
        0xe8, 0xeb, 0xff, 0xff, 0xff, 0x85, 0xc0, 0x0f, 0x94, 0xc0, 0x0f, 0xb6, 0xc0, 0xc3, 0x90, 0x90,
        // call word; cmp eax,-1; sete al; movzx eax,al; ret
        0xe8, 0x9b, 0xff, 0xff, 0xff, 0x83, 0xf8, 0xff, 0x0f, 0x94, 0xc0, 0x0f, 0xb6, 0xc0, 0xc3,
    ];
    let file = common::scratch_file("low-word-test", "bin");
    std::fs::write(&file, code).unwrap();
    let mut argv = vec!["decompile-all", file.to_str().unwrap(), "--raw-image", "--target", "x86:LE:64:default:gcc"];
    argv.extend(["--base", "0x1000", "--entry", "0x1000"]);
    let rest = ["0x1070=mixed", "0x1080=mixed_is_zero", "0x1090=again", "0x10a0=again_is_zero", "0x10b0=word_is_minus_one"];
    for entry in rest {
        argv.extend(["--define-function", entry]);
    }
    for entry in ["0x1000=load", "0x1010=is_zero", "0x1020=is_five", "0x1030=top", "0x1040=top_is_zero", "0x1050=word", "0x1060=word_is_five"] {
        argv.extend(["--define-function", entry]);
    }
    let (c, stderr, status) = common::run_kuna(&argv);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(status, 0, "{stderr}");
    assert!(c.contains("unsigned long load(unsigned long *a0)"), "{c}");
    for cut in ["(int)load(a0) == 0", "(int)load(a0) == 5"] {
        assert!(c.contains(cut) || cut.ends_with('0') && c.contains("!(int)load(a0)"), "{cut}: {c}");
    }
    let body = |name: &str| {
        let start = c.find(&format!("// Function: {name} @")).unwrap_or_else(|| panic!("{name}: {c}"));
        c[start..].split("\n// Function: ").next().unwrap()
    };
    assert!(!c.contains("(int)top(") && !body("word_is_five").contains("(int)word("), "{c}");
    // One return of several that leaves the upper part set is enough, in a recursive function too.
    assert!(body("mixed_is_zero").contains("(int)mixed("), "{c}");
    assert!(body("again_is_zero").contains("(int)again("), "{c}");
    // The sign of the constant counts in the comparison.
    assert!(body("word_is_minus_one").contains("(int)word("), "{c}");
}

/// Eighty operations between the call and the test, all in 32 bits. C cuts the result with a
/// cast, or by assigning it to an `int`.
#[test]
fn a_test_behind_a_long_expression_is_cut_as_well() {
    #[rustfmt::skip]
    let mut code = vec![
        // load: mov rax,[rdi]; ret
        0x48, 0x8b, 0x07, 0xc3, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        // call load
        0xe8, 0xeb, 0xff, 0xff, 0xff,
    ];
    for _ in 0..40 {
        // imul eax,eax,3; xor eax,5
        code.extend([0x6b, 0xc0, 0x03, 0x83, 0xf0, 0x05]);
    }
    // test eax,eax; sete al; movzx eax,al; ret
    code.extend([0x85, 0xc0, 0x0f, 0x94, 0xc0, 0x0f, 0xb6, 0xc0, 0xc3]);
    let file = common::scratch_file("low-word-chain", "bin");
    std::fs::write(&file, code).unwrap();
    let mut argv = vec!["decompile-all", file.to_str().unwrap(), "--raw-image", "--target", "x86:LE:64:default:gcc"];
    argv.extend(["--base", "0x1000", "--entry", "0x1000"]);
    argv.extend(["--define-function", "0x1000=load", "--define-function", "0x1010=mixes"]);
    let (c, stderr, status) = common::run_kuna(&argv);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(status, 0, "{stderr}");
    let assigned = c.contains("int v1;") && c.contains("  v1 = load(a0);");
    assert!(c.contains("int)load(a0)") || assigned, "{c}");
}

/// `main` calls `audit_leaf` through an address it loads, so the call has no target yet when
/// what its callee returns is looked up. The round that adds the cut names it.
#[test]
fn a_call_resolved_late_gets_the_cut_and_no_warning() {
    let (c, stderr, status) = common::run_kuna(&["decompile-all", &common::fixture("xrefpairs_rv64")]);
    assert_eq!(status, 0, "{stderr}");
    assert!(c.contains("(int)audit_leaf(3)"), "{c}");
    assert!(!c.contains("is wider than what the binary uses"), "{c}");
}
