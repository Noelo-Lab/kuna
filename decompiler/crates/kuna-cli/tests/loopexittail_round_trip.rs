//! (kuna `loopexitcond tail`, `calltail`) The exit tests that end a `do` loop's body
//! print as its condition. The gcc -O0 image (two functions built at -O2) is
//! printed under every value; the loop lines each value prints must appear,
//! and the printed C is compiled beside the fixture source (functions renamed
//! `s_<name>`) under gcc and clang at -O0 and -O2: on every input each printed
//! function must return what the source returns, leave the same globals and
//! make the same calls in the same order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/loopexittail.c");

const FUNCS: &[&str] = &["flush", "trim", "three", "capped", "spaces", "between", "polled", "drained"];

const PRELUDE: &str = "#include <stdbool.h>\n#include <string.h>\n#define LOOPEXITTAIL_NO_MAIN\n";

/// Runs each printed function and its source twin on the same feed and
/// compares the result, the call log and the globals the functions leave.
const MAIN: &str = r#"
static int bad;
struct run { long ret; int log[64]; int n; const char *feed; int seen; };
static void take(struct run *r, long ret) {
  r->ret = ret; r->n = norder; memcpy(r->log, order, sizeof order); r->feed = feed; r->seen = seen;
}
static void same(const char *what, const char *in, struct run *g, struct run *w) {
  if (g->ret != w->ret || g->n != w->n || memcmp(g->log, w->log, g->n * sizeof(int)) || g->feed != w->feed
      || g->seen != w->seen) {
    printf("%s(\"%s\"): %ld after %d calls, want %ld after %d\n", what, in, g->ret, g->n, w->ret, w->n);
    bad++;
  }
}
#define RUN(name, in, ...) do { \
    struct run g, w; \
    feed = in; seen = -1; norder = 0; take(&g, (long)name(__VA_ARGS__)); \
    feed = in; seen = -1; norder = 0; take(&w, (long)s_##name(__VA_ARGS__)); \
    same(#name, in, &g, &w); \
  } while (0)
int main(void) {
  static const char *F[] = {"", "a", "ab\nc", "xy", "yx", "abcdefghij", "a b.c", " .", "ba", "\xff" "a",
                            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"};
  for (unsigned i = 0; i < sizeof F / sizeof F[0]; i++) {
    char s[48];
    size_t n = strlen(F[i]);
    memcpy(s, F[i], n + 1);
    RUN(flush, F[i], 1);
    for (size_t k = 1; k <= n; k++)
      RUN(trim, F[i], s, s + k);
    RUN(three, F[i], 2);
    RUN(capped, F[i], 3);
    RUN(spaces, F[i], 4);
    RUN(between, F[i], 5);
    RUN(polled, F[i], 6);
    RUN(drained, F[i], 1);
    RUN(drained, F[i], 7);
  }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["tail", "calltail", "alltail"], "flush", "  } while (v1 != 10 && v1 != -1);"),
    (&["off", "on"], "flush", "    if (v1 == 10) break;"),
    (&["tail", "calltail", "alltail"], "trim", "  } while (v1 >= a0 && *v1 == ' ');"),
    (&["off", "on"], "trim", "    if (v1 < a0) break;"),
    (&["tail", "calltail", "alltail"], "capped", "  } while (3 >= v1 && 0 < (int)next(a0));"),
    (&["off", "on"], "capped", "    if (3 < v1) break;"),
    (&["tail", "calltail", "alltail"], "between", "  } while (v1 != 0x62 && v1 != -1);"),
    (&["off", "on"], "between", "    if (v1 == 0x62) break;"),
    (&["off", "on", "tail", "calltail", "alltail"], "between", "    if (v1 == 0x61) break;"),
    (&["off", "on", "tail", "calltail", "alltail"], "spaces", "    if (v1 == 0x20) continue;"),
    (&["off", "on", "tail", "calltail", "alltail"], "spaces", "  } while (v1 != -1);"),
    (&["alltail"], "polled", "  } while (0x12d > v1 && 1 <= (int)next(a0 + 1));"),
    (&["off", "on", "tail", "calltail"], "polled", "    if (0x12d <= v1) break;"),
    (&["calltail", "alltail"], "drained", "  } while (v1 > 0 && v1 != a0 + 0x61);"),
    (&["off", "on", "tail"], "drained", "    if (v1 <= 0) break;"),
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
fn loop_tail_exit_tests_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("loopexittail_gcc_O0_x86_64");
    for value in ["off", "on", "tail", "calltail", "alltail"] {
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
                let src = common::scratch_file(&format!("loopexittail-{value}-{cc}{level}"), "c");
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
