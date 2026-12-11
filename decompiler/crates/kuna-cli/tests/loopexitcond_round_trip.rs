//! (kuna `loopexitcond`) The exit tests that open a loop print as its
//! condition. The gcc -O0 image is printed under both values; the loop lines
//! each value prints must appear, and the printed C is compiled beside the
//! fixture source (functions renamed `s_<name>`) under gcc and clang at -O0
//! and -O2: on every input each printed function must return what the source
//! returns, leave the same buffer and global state, and make the same calls
//! in the same order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/loopexitcond.c");

const FUNCS: &[&str] = &["gets_until", "total", "skip", "retry", "two", "upto"];

const PRELUDE: &str = "#include <stdbool.h>\n#include <string.h>\n#define LOOPEXITCOND_NO_MAIN\n";

/// Runs each printed function and its source twin on the same feed and
/// failure count and compares the result (as an `int`, the width both return), the call log, the buffer and the
/// globals the functions leave.
const MAIN: &str = r#"
static int bad;
struct run { long ret; int log[64]; int n; char buf[8]; const char *feed; int errs; int seen; };
static void take(struct run *r, long ret, const char *buf) {
  r->ret = ret; r->n = norder; memcpy(r->log, order, sizeof order); memcpy(r->buf, buf, 8);
  r->feed = feed; r->errs = errs; r->seen = seen;
}
static void same(const char *what, const char *in, int arg, struct run *g, struct run *w) {
  if (g->ret != w->ret || g->n != w->n || memcmp(g->log, w->log, g->n * sizeof(int)) || memcmp(g->buf, w->buf, 8)
      || g->feed != w->feed || g->errs != w->errs || g->seen != w->seen) {
    printf("%s(\"%s\", %d): %ld after %d calls, want %ld after %d\n", what, in, arg, g->ret, g->n, w->ret, w->n);
    bad++;
  }
}
#define RUN(name, in, e, arg, ...) do { \
    struct run g, w; char b[8]; \
    memset(b, 'x', 8); feed = in; errs = e; seen = -1; norder = 0; take(&g, (int)name(__VA_ARGS__), b); \
    memset(b, 'x', 8); feed = in; errs = e; seen = -1; norder = 0; take(&w, (int)s_##name(__VA_ARGS__), b); \
    same(#name, in, arg, &g, &w); \
  } while (0)
int main(void) {
  static const char *F[] = {"", "a", "ab:c", "abcdefghij", ";", "a b.c", "  .", "x\xff" "y", "abc"};
  for (unsigned i = 0; i < sizeof F / sizeof F[0]; i++) {
    for (int n = 0; n <= 4; n++)
      RUN(gets_until, F[i], 0, n, b, n, 7);
    RUN(total, F[i], 0, 0, 1);
    RUN(skip, F[i], 0, 0, 2);
    RUN(two, F[i], 0, 0, 3);
    if (strchr(F[i], 'c'))
      RUN(upto, F[i], 0, 'c', 4, 'c');
    RUN(upto, F[i], 0, -1, 4, -1);
  }
  for (int e = 0; e <= 3; e++)
    for (int k = 3; k <= 5; k++)
      RUN(retry, "", e, k, 5, k);
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["on"], "gets_until", "  while ((v1 = next(a2)) != -1 && !stop(v1)) {"),
    (&["off"], "gets_until", "    if (stop(v1)) break;"),
    (&["on"], "total", "  while ((v1 = next(a0)) > 0) {"),
    (&["off"], "total", "    if (v1 <= 0) break;"),
    (&["on"], "retry", "  while (0 > (int)poll1(a0) && a1 == 4) {"),
    (&["off"], "retry", "    if (0 <= (int)poll1(a0)) break;"),
    (&["on", "off"], "skip", "  while ((v1 = next(a0), v1 != -1 && (v1 != 0x2e))) {"),
    (&["on", "off"], "two", "    v1 = next(a0);"),
    (&["on", "off"], "upto", "    if (v1 == a1) break;"),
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
fn loop_exit_tests_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("loopexitcond_gcc_O0_x86_64");
    for value in ["off", "on"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "loopexitcond", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "loopexitcond {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} loopexitcond {value}, {line:?}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("loopexitcond-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (loopexitcond {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with loopexitcond {value} and built by {cc} {level} computes a different \
                     value or makes its calls in another order:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
