//! (kuna `loopexitcond`) A `do` loop whose body is one call the bottom test
//! reads prints as a busy wait, `while ((x = call()) > 0) {}`. The gcc -O2
//! image is printed under `on` and `off`; the loop lines each value prints
//! must appear, and the printed C is compiled beside the fixture source
//! (functions renamed `s_<name>`) under gcc and clang at -O0 and -O2: on every
//! input each printed function must return what the source returns and make
//! the same calls with the same arguments in the same order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/busywait.c");

const FUNCS: &[&str] = &["wait_ready", "wait_value", "wait_flag", "wait_upto", "wait_count", "drain", "drain_upto"];

const PRELUDE: &str = "#include <string.h>\n#define BUSYWAIT_NO_MAIN\n";

/// Runs each printed function and its source twin on the same sequence and
/// compares the result, the call log and how far the sequence was read.
const MAIN: &str = r#"
static int bad;
struct run { int ret; int log[64]; int n; long used; int seen; };
static void take(struct run *r, int ret, const int *start) {
  r->ret = ret; r->n = norder; memcpy(r->log, order, sizeof order); r->used = seq - start; r->seen = seen;
}
static void same(const char *what, int row, struct run *g, struct run *w) {
  if (g->ret != w->ret || g->n != w->n || memcmp(g->log, w->log, g->n * sizeof(int)) || g->used != w->used
      || g->seen != w->seen) {
    printf("%s(row %d): %d after %d calls, want %d after %d\n", what, row, g->ret, g->n, w->ret, w->n);
    bad++;
  }
}
#define RUN(name, row, ...) do { \
    struct run g, w; \
    seq = S[row]; norder = 0; seen = 0; take(&g, (int)name(__VA_ARGS__), S[row]); \
    seq = S[row]; norder = 0; seen = 0; take(&w, (int)s_##name(__VA_ARGS__), S[row]); \
    same(#name, row, &g, &w); \
  } while (0)
#define VOID(name, row, ...) do { \
    struct run g, w; \
    seq = S[row]; norder = 0; seen = 0; name(__VA_ARGS__); take(&g, 0, S[row]); \
    seq = S[row]; norder = 0; seen = 0; s_##name(__VA_ARGS__); take(&w, 0, S[row]); \
    same(#name, row, &g, &w); \
  } while (0)
static const int S[][8] = {
  {1}, {0, 1, 5, 9}, {-1, -7, 3, 1, 0}, {2, 3, 4, 0, 1, 7}, {9, 8, 1, -1}, {-5, -3, -1, 1, 0, 2, 7, 1},
};
int main(void) {
  for (int row = 0; row < (int)(sizeof S / sizeof S[0]); row++) {
    VOID(wait_ready, row, row + 1);
    RUN(wait_value, row, row + 2);
    VOID(wait_flag, row, row + 3);
    RUN(wait_upto, row, row + 4, 1);
    RUN(wait_count, row, row + 5);
    RUN(drain, row);
    RUN(drain_upto, row, 1);
  }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["on"], "drain", "  while (0 < (v1 = poll2(v2))) {"),
    (&["off"], "drain", "  } while (0 < v1);"),
    (&["on", "off"], "drain_upto", "  } while (v1 != a0);"),
    (&["on", "off"], "wait_value", "  } while (v1 < 0);"),
    (&["on", "off"], "wait_count", "    seen += 1;"),
    (&["on", "off"], "wait_ready", "  while (poll2(a0) != 1) {"),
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
fn busy_waits_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("busywait_gcc_O2_x86_64");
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
                let src = common::scratch_file(&format!("busywait-{value}-{cc}{level}"), "c");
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
