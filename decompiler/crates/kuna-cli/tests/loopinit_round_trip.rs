//! (kuna `looptest`) Loops whose guard's skip path delivers the value the loop
//! overwrites. gcc rotates `r = K; while (c) r = f(); return r;` into
//! `if (!c) return K; do r = f(); while (c); return r;`, and looptest prints it
//! as `r = K; while (c) ...` without the guard. The gcc -O2 image is printed
//! under `proven` and `binary`; the loop lines each value prints must appear,
//! and the printed C is compiled beside the fixture source (functions renamed
//! `s_<name>`) under gcc and clang at -O0 and -O2: whether the loop runs zero,
//! one or several times, each printed function must return what the source
//! returns, store the same results and make the same calls in the same order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/loopinit.c");

const FUNCS: &[&str] = &["charloop", "lasttwice", "stepsum"];

const PRELUDE: &str = "#define LOOPINIT_NO_MAIN\n";

/// Runs each printed function and its source twin from the same state and
/// compares the result, the stores and the call log each leaves.
const MAIN: &str = r#"
#include <string.h>
static int bad;
struct run { long r; long out[2]; long log[64]; int n; int done; };
static void take(struct run *s, long r, const long *out) {
  s->r = r; memcpy(s->out, out, sizeof s->out); memcpy(s->log, order, sizeof order); s->n = norder; s->done = done;
}
static void same(const char *what, int k, struct run *g, struct run *w) {
  if (g->r != w->r || memcmp(g->out, w->out, sizeof g->out) || g->n != w->n || g->done != w->done
      || memcmp(g->log, w->log, sizeof g->log)) {
    printf("%s(%d): returned %ld after %d calls, want %ld after %d\n", what, k, g->r, g->n, w->r, w->n);
    bad++;
  }
}
static void reset(int k) { memset(order, 0, sizeof order); norder = 0; limit = k; done = k == 0; }
#define RUN(name, k, ...) do { \
    struct run g, w; long out[2] = {-7, -7}; long r; \
    reset(k); r = name(__VA_ARGS__); take(&g, r, out); \
    out[0] = out[1] = -7; reset(k); r = s_##name(__VA_ARGS__); take(&w, r, out); \
    same(#name, k, &g, &w); \
  } while (0)
int main(void) {
  struct node list[5];
  for (int k = 0; k <= 4; k++) {
    for (int i = 0; i < k; i++) { list[i].v = 3 * i + 1; list[i].next = i + 1 < k ? &list[i + 1] : 0; }
    RUN(charloop, k);
    RUN(stepsum, k);
    RUN(lasttwice, k, k ? list : 0, out);
  }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["proven"], "charloop", "  v1 = 1;"),
    (&["proven"], "charloop", "  while (!done) {"),
    (&["binary"], "charloop", "    return 1;"),
    (&["binary"], "charloop", "  } while (!done);"),
    (&["proven"], "lasttwice", "  v1 = 0;"),
    (&["proven"], "lasttwice", "  while (a0) {"),
    (&["binary"], "lasttwice", "  if (a0) {"),
    (&["proven", "binary"], "stepsum", "  v1 = 1;"),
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
fn loop_initial_values_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("loopinit_gcc_O2_x86_64");
    for value in ["binary", "proven"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "looptest", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "looptest {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} looptest {value}, {line:?}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("loopinit-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (looptest {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with looptest {value} and built by {cc} {level} returns, stores or calls \
                     something else:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
