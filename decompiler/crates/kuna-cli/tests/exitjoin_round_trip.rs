//! (kuna `exitjoin`) A loop's exits keep, or get back, one return block. The
//! gcc -O2 image is printed under `off`, `keep` and `on`; the loop lines each
//! value prints must appear, and the printed C is compiled beside the fixture
//! source (functions renamed `s_<name>`) under gcc and clang at -O0 and -O2: on
//! every input each printed function must make the same calls in the same
//! order and leave the same list and counter as the source.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/exitjoin.c");

const FUNCS: &[&str] = &["emit", "walk", "drain"];

const PRELUDE: &str = "#include <stdbool.h>\n#include <string.h>\n#define EXITJOIN_NO_MAIN\n";

/// Runs each printed function and its source twin on the same input and
/// compares the call log, the counter and the list each leaves.
const MAIN: &str = r#"
static int bad;
struct run { int log[64]; int n; int seen; int ids[4]; };
static void take(struct run *r, struct node *l) {
  r->n = norder; memcpy(r->log, order, sizeof order); r->seen = seen;
  for (int i = 0; i < 4; i++) r->ids[i] = l ? l[i].id : 0;
}
static void same(const char *what, int k, struct run *g, struct run *w) {
  if (g->n != w->n || memcmp(g->log, w->log, g->n * sizeof(int)) || g->seen != w->seen
      || memcmp(g->ids, w->ids, sizeof g->ids)) {
    printf("%s #%d: %d calls, seen %d; want %d calls, seen %d\n", what, k, g->n, g->seen, w->n, w->seen);
    bad++;
  }
}
static void list(struct node *l, const int *ids, int len) {
  for (int i = 0; i < 4; i++) { l[i].id = ids[i]; l[i].next = i + 1 < len ? &l[i + 1] : 0; }
}
int main(void) {
  static const char T[][8] = {"", "a", "\x01\x7f", "\x81\x9f\xff", "ab!\n", "x\0y"};
  static const int L[][4] = {{1, 2, 3, 4}, {-1, 500, 5, 0}, {7, 7, 101, 99}, {0, 0, 0, 0}};
  struct run g, w;
  struct node a[4], b[4];
  int k = 0;
  for (unsigned i = 0; i < sizeof T / sizeof T[0]; i++)
    for (int n = -1; n <= 4; n++, k++) {
      norder = 0; seen = 0; emit(T[i], n); take(&g, 0);
      norder = 0; seen = 0; s_emit(T[i], n); take(&w, 0);
      same("emit", k, &g, &w);
    }
  for (unsigned i = 0; i < sizeof L / sizeof L[0]; i++)
    for (int len = 0; len <= 4; len++)
      for (int s = 0; s <= 2; s++, k++) {
        list(a, L[i], len); list(b, L[i], len);
        norder = 0; seen = s; walk(len ? a : 0); take(&g, a);
        norder = 0; seen = s; s_walk(len ? b : 0); take(&w, b);
        same("walk", k, &g, &w);
      }
  for (unsigned i = 0; i < sizeof T / sizeof T[0]; i++)
    for (long n = 0; n <= 4; n++, k++) {
      norder = 0; seen = 0; drain(T[i], n); take(&g, 0);
      norder = 0; seen = 0; s_drain(T[i], n); take(&w, 0);
      same("drain", k, &g, &w);
    }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["off"], "emit", "  while( true ) {"),
    (&["keep", "on"], "emit", "  while (a0 != v1) {"),
    (&["off", "keep"], "walk", "  while( true ) {"),
    (&["on"], "walk", "  while (a0) {"),
    // dedupitetail puts drain's latch test back, so it prints one way.
    (&["off", "keep", "on"], "drain", "  while (a1) {"),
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
fn loop_exit_returns_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("exitjoin_gcc_O2_x86_64");
    for value in ["off", "keep", "on"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "exitjoin", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "exitjoin {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} exitjoin {value}, {line:?}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("exitjoin-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (exitjoin {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with exitjoin {value} and built by {cc} {level} makes other calls or \
                     leaves another state:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
