//! (kuna `chainassoc`) A `&&` / `||` chain prints left to right. The gcc -O0
//! image is printed under both values; the lines each value prints must
//! appear (the right-nested operands under `tree`, the flat chains under
//! `flat`, and under both the mixed chain and the comma operand that keep
//! their parentheses and the `||` heading a nested clause that takes its
//! own), and the printed C is compiled beside the fixture source
//! (functions renamed `s_<name>`) under gcc and clang at -O0 and -O2: for
//! every combination of operand values each printed function must return what
//! the source returns and call the logging operands in the same order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/chainassoc.c");

const FUNCS: &[&str] = &["kex", "odd", "keep", "comma", "scan", "range", "sep"];

const PRELUDE: &str = "#include <stdbool.h>\n#include <string.h>\n#define CHAINASSOC_NO_MAIN\n";

/// Calls each printed function and its source twin through prototype-less
/// pointers on the same inputs and compares the result, read at the width
/// the printed C returns, and the operand log `order[0..norder]`.
const MAIN: &str = r#"
#define F(f) ((long (*)())(void (*)())f)
static int bad;
static void same(const char *what, int in, long got, const int *log, int n, long want) {
  int ok = got == want && n == norder && !memcmp(log, order, n * sizeof *log);
  if (!ok) {
    printf("%s(%x): %ld after", what, in, got);
    for (int i = 0; i < n; i++) printf(" %d", log[i]);
    printf(", want %ld after", want);
    for (int i = 0; i < norder; i++) printf(" %d", order[i]);
    printf("\n");
    bad++;
  }
}
#define RUN(name, R, in, ...) do { \
    int log[8]; norder = 0; long g = (R)F(name)(__VA_ARGS__); int n = norder; memcpy(log, order, sizeof log); \
    norder = 0; long w = (R)s_##name(__VA_ARGS__); \
    same(#name, in, g, log, n, w); \
  } while (0)
int main(void) {
  static const int PASS[5] = {1, 49, 4, 5, 6}, FAIL[5] = {0, 50, 5, 6, 7};
  for (int m = 0; m < 32; m++) {
    int v[5];
    for (int i = 0; i < 5; i++) v[i] = (m >> i & 1) ? FAIL[i] : PASS[i];
    RUN(kex, int, m, v[0], v[1], v[2], v[3], v[4]);
    RUN(odd, int, m, v[0], v[1], v[2], v[3], v[4]);
    RUN(comma, int, m, v[0], v[1], v[2], v[3], (m >> 4 & 1) ? 2 : 0);
    if (m < 8)
      RUN(keep, int, m, (m & 1) ? 4 : 3, (m & 2) ? 5 : 4, (m & 4) ? 6 : 5);
  }
  static const int R[] = {-3, 0, 1, 4, 5, 6, 7, 8, 49, 50};
  for (unsigned i = 0; i < sizeof R / sizeof R[0]; i++)
    RUN(range, unsigned char, R[i], R[i]);
  static const char C[] = ".:/-_x";
  for (int m = 0; m < 12; m++) {
    char s[3] = {C[m % 6], C[(m + 3) % 6], 0};
    RUN(scan, int, m, s, m / 6);
  }
  static const char *S[] = {"ab", "a\tb", "x\n", "\r", "a:b", "a b", "", "zz:"};
  for (unsigned i = 0; i < sizeof S / sizeof S[0]; i++)
    for (int k = 2; k <= 4; k++)
      RUN(sep, int, i * 8 + k, S[i], k);
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["tree"], "kex", "(t(2,a2) != 5)) && ((t(3,a3) != 6 && (t(4,a4) != 7))));"),
    (&["flat"], "kex", "(t(2,a2) != 5)) && t(3,a3) != 6 && (t(4,a4) != 7));"),
    (&["tree"], "odd", "(t(2,a2) == 5)) || ((t(3,a3) == 6 || (t(4,a4) == 7))));"),
    (&["flat"], "odd", "(t(2,a2) == 5)) || t(3,a3) == 6 || (t(4,a4) == 7));"),
    (&["tree"], "scan", "(a0[v1] != '/')) && (((a0[v1] != '-' && (a0[v1] != '_')) && (a1 & 1))))"),
    (&["flat"], "scan", "(a0[v1] != '/')) && a0[v1] != '-' && (a0[v1] != '_') && (a1 & 1))"),
    (&["tree"], "range", "  return (v1 < 5 || 7 < v1) && (1 <= v1 && v1 <= 0x31);"),
    (&["flat"], "range", "  return (v1 < 5 || 7 < v1) && 1 <= v1 && v1 <= 0x31;"),
    (&["tree", "flat"], "keep", "  return ((t(0,a0) == 3) || ((t(1,a1) != 5 && (t(2,a2) != 6))));"),
    (&["tree", "flat"], "comma", "(t(2,a2) != 5)) && ((v1 = t(3,a3), v1 != 6 && (a4 + v1 != 7))))"),
    (&["tree", "flat"], "sep", "(v1 == '\\r')) || (((v1 == ':' || v1 == ' ') && (a1 != 3))))"),
];

/// The printed function `name`, from its header comment to the next.
fn function<'a>(text: &'a str, name: &str) -> &'a str {
    let start = text.find(&format!("// Function: {name} @")).unwrap_or_else(|| panic!("no {name}:\n{text}"));
    let rest = &text[start + 1..];
    &text[start..start + 1 + rest.find("// Function:").unwrap_or(rest.len())]
}

/// The source with every fixture function renamed `s_<name>`.
fn reference() -> String {
    let mut src = SOURCE.to_string();
    for name in FUNCS {
        src = src.replace(&format!(" {name}("), &format!(" s_{name}("));
    }
    src
}

#[test]
fn a_flat_chain_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("chainassoc_gcc_O0_x86_64");
    for value in ["tree", "flat"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "chainassoc", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "chainassoc {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} chainassoc {value}, {line:?}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("chainassoc-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (chainassoc {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with chainassoc {value} and built by {cc} {level} computes a different value \
                     or calls its operands in another order:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
