//! (kuna `dedupitetail thread`) A latch test the compiler jumped past is put
//! back and the two latches join. The gcc -O2 image is printed under `latch`
//! and `thread`; the loop lines each value prints must appear, and the printed
//! C is compiled beside the fixture source (functions renamed `s_<name>`) under
//! gcc and clang at -O0 and -O2: on every input each printed function must
//! return what the source returns, leave the same buffer state and make the
//! same calls in the same order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/latchthread.c");

const FUNCS: &[&str] = &["skip_lines", "count_amp"];

const PRELUDE: &str = "#include <stdbool.h>\n#include <string.h>\n#define LATCHTHREAD_NO_MAIN\n";

/// Runs each printed function and its source twin on the same buffer and
/// refill count and compares the result, the call log and the buffer state.
const MAIN: &str = r#"
static int bad;
struct run { long ret; int log[64]; int n; long pos, lim; int refills; };
static void take(struct run *r, long ret, char *text) {
  r->ret = ret; r->n = norder; memcpy(r->log, order, sizeof order);
  r->pos = pos - text; r->lim = lim - text; r->refills = refills;
}
static void same(const char *what, const char *in, long arg, struct run *g, struct run *w) {
  if (g->ret != w->ret || g->n != w->n || memcmp(g->log, w->log, g->n * sizeof(int)) || g->pos != w->pos
      || g->lim != w->lim || g->refills != w->refills) {
    printf("%s(\"%s\", %ld): %ld after %d calls, want %ld after %d\n", what, in, arg, g->ret, g->n, w->ret, w->n);
    bad++;
  }
}
static void setup(char *text, const char *in, int cut, int r) {
  size_t len = strlen(in);
  memcpy(text, in, len + 1);
  pos = text; end = text + len; lim = text + (cut < (int)len ? cut : (int)len); refills = r; norder = 0;
}
int main(void) {
  static const char *F[] = {"", "a", "\n", "a\nb\n\nc", "\n\n\n\n", "abc\n", "x&y&&\n&"};
  char text[32];
  for (unsigned i = 0; i < sizeof F / sizeof F[0]; i++) {
    for (int cut = 0; cut <= 4; cut++)
      for (int r = 0; r <= 2; r++)
        for (long lines = 0; lines <= 5; lines++) {
          struct run g, w;
          setup(text, F[i], cut, r); take(&g, skip_lines(lines), text);
          setup(text, F[i], cut, r); take(&w, s_skip_lines(lines), text);
          same("skip_lines", F[i], lines, &g, &w);
        }
    if (count_amp(F[i]) != s_count_amp(F[i])) {
      printf("count_amp(\"%s\"): %ld, want %ld\n", F[i], count_amp(F[i]), s_count_amp(F[i]));
      bad++;
    }
  }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["thread"], "skip_lines", "  while (a0) {"),
    (&["latch"], "skip_lines", "  for (; a0; a0 = a0 + -1) {"),
    (&["thread"], "count_amp", "    if (v1 == '&')"),
    (&["latch"], "count_amp", "    while( true ) {"),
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
fn threaded_latch_tests_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("latchthread_gcc_O2_x86_64");
    for value in ["latch", "thread"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "dedupitetail", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "dedupitetail {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} dedupitetail {value}, {line:?}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("latchthread-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (dedupitetail {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with dedupitetail {value} and built by {cc} {level} computes a different \
                     value or makes its calls in another order:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
