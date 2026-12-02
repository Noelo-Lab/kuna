//! (kuna `selectarith`) Arithmetic over one comparison prints as the choice it
//! computes. The gcc -O2 image is printed under the default `auto` (two returns
//! for a returned choice, `?:` elsewhere) and under `ternary`; each printed
//! function is compiled beside the fixture source (renamed `s_<name>`) under
//! gcc and clang at -O0 and -O2 and must compute what the source computes on
//! both truth values of its comparison and at the boundaries of each operand.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/selectarith_x86_64.c");

const FUNCS: &[&str] = &[
    "set_filename", "pick_size", "scaled", "sign_of", "compare_id", "offset_of", "below", "borrow_mask", "wide",
    "wide_borrow", "set_mode", "two_flags", "pass_arg", "guarded",
];

/// What the default prints: two returns (in braces when they are an `if`'s
/// whole body), a stored and a passed `?:`, and the sum of two comparisons as
/// its arithmetic.
const AUTO_LINES: &[&str] = &[
    "  if (!a0)\n    return -10;\n  return 0;",
    "  if (a0 == 10)\n    return 1;\n  return -1;",
    "  if (!a0)\n    return 0x2cc;\n  return -1;",
    "  if (a0 < a1)\n    return 0xffffff00;\n  return 0;",
    "  if (a0 < a1)\n    return -1;\n  return 0;",
    "  if (!a0)\n    return 0x10;\n  return 0x18;",
    "mode = (!a0) ? 1 : 2;",
    "use((9 < a0) ? '\\a' : '\\x03');",
    "return (a0 == 0) + (a1 == 0);",
    "    if (a0 != -1) {\n      if (a0 == 7)\n        return 3;\n      return -1;\n    }\n    return 2;",
];

const TERNARY_LINES: &[&str] = &["return (!a0) ? -10 : 0;", "return (a0 < a1) ? -0x10 : 7;", "mode = (!a0) ? 1 : 2;"];

const MAIN: &str = r#"
#include <limits.h>
#include <stdio.h>
#define F(ret, f) ((ret (*)())(void (*)())f)
static int bad;
static void check(const char *what, long long x, unsigned long long got, unsigned long long want) {
  if (got != want) { printf("%s [%lld]: %llx, want %llx\n", what, x, got, want); bad++; }
}
static int used;
void use(int v) { used = v; }
int main(void) {
  static const int V[] = {INT_MIN, INT_MIN + 1, -11, -10, -2, -1, 0, 1, 2, 6, 7, 8, 9, 10, 11, INT_MAX - 1, INT_MAX};
  static const unsigned int U[] = {0, 1, 2, 0x7fffffff, 0x80000000u, 0xfffffffeu, 0xffffffffu};
  static const long L[] = {LONG_MIN, -1, 0, 1, LONG_MAX};
  static const unsigned long UL[] = {0, 1, 0x7fffffffffffffffUL, 0x8000000000000000UL, ~0UL};
  struct box b0 = {3, 0}, b1 = {3, 1}, b2 = {3, -1};
  check("set_filename", 0, (unsigned)F(int, set_filename)((char *)0), (unsigned)s_set_filename(0));
  check("set_filename", 1, (unsigned)F(int, set_filename)("x"), (unsigned)s_set_filename("x"));
  check("pick_size", 0, (unsigned)F(int, pick_size)(&b0), (unsigned)s_pick_size(&b0));
  check("pick_size", 1, (unsigned)F(int, pick_size)(&b1), (unsigned)s_pick_size(&b1));
  check("pick_size", 2, (unsigned)F(int, pick_size)(&b2), (unsigned)s_pick_size(&b2));
  for (unsigned i = 0; i < sizeof V / sizeof V[0]; i++) {
    int x = V[i];
    unsigned short s = (unsigned short)x, t = (unsigned short)(x >> 3);
    check("scaled", x, (unsigned char)F(int, scaled)(s, t), (unsigned char)s_scaled(s, t));
    check("scaled=", x, (unsigned char)F(int, scaled)(s, s), (unsigned char)s_scaled(s, s));
    check("sign_of", x, (unsigned)F(int, sign_of)(x), (unsigned)s_sign_of(x));
    check("compare_id", x, (unsigned)F(int, compare_id)(x), (unsigned)s_compare_id(x));
    check("offset_of", x, (unsigned char)F(int, offset_of)(x), (unsigned char)s_offset_of(x));
    mode = 5; F(void, set_mode)(x); int m = mode; mode = 5; s_set_mode(x);
    check("set_mode", x, (unsigned)m, (unsigned)mode);
    for (unsigned j = 0; j < sizeof V / sizeof V[0]; j++)
      check("two_flags", x, (unsigned char)F(int, two_flags)(x, V[j]), (unsigned char)s_two_flags(x, V[j]));
    used = 99; F(void, pass_arg)(x); int u = used; used = 99; s_pass_arg(x);
    check("pass_arg", x, (unsigned char)u, (unsigned char)used);
    check("guarded", x, (unsigned long)F(long, guarded)(x), (unsigned long)s_guarded((unsigned)x));
  }
  for (unsigned i = 0; i < sizeof U / sizeof U[0]; i++)
    for (unsigned j = 0; j < sizeof U / sizeof U[0]; j++) {
      check("below", i * 8 + j, (unsigned)F(long, below)(U[i], U[j]), s_below(U[i], U[j]));
      check("borrow_mask", i * 8 + j, (unsigned)F(int, borrow_mask)(U[i], U[j]), (unsigned)s_borrow_mask(U[i], U[j]));
    }
  for (unsigned i = 0; i < sizeof L / sizeof L[0]; i++)
    check("wide", L[i], (unsigned long)F(long, wide)(L[i]), (unsigned long)s_wide(L[i]));
  for (unsigned i = 0; i < sizeof UL / sizeof UL[0]; i++)
    for (unsigned j = 0; j < sizeof UL / sizeof UL[0]; j++)
      check("wide_borrow", i * 8 + j, (unsigned long)F(long, wide_borrow)(UL[i], UL[j]), s_wide_borrow(UL[i], UL[j]));
  return bad != 0;
}
"#;

/// The source with every fixture function renamed `s_<name>`.
fn reference() -> String {
    let mut src = SOURCE.to_string();
    for name in FUNCS {
        src = src.replace(&format!(" {name}("), &format!(" s_{name}("));
    }
    src
}

#[test]
fn a_select_computed_without_a_branch_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("selectarith_gcc_O2_x86_64");
    for (mode, lines) in [("auto", AUTO_LINES), ("ternary", TERNARY_LINES)] {
        let (text, err, rc) = common::run_kuna(&[
            "decompile-all",
            path.as_str(),
            "--functions",
            funcs.as_str(),
            "--option",
            "selectarith",
            mode,
        ]);
        assert_eq!(rc, 0, "{mode}: {err}");
        for line in lines {
            assert!(text.contains(line), "{mode} does not print `{line}`:\n{text}");
        }
        assert!(!text.contains("-(unsigned"), "{mode} keeps select arithmetic:\n{text}");
        let program = format!("{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("selectarith-{mode}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C ({mode}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the {mode} print built by {cc} {level} computes a different value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
