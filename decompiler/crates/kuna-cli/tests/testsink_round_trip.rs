//! (kuna `testsink`) A loop latch's statements run ahead of the exit test in
//! front of them. The gcc -O2 image is printed under both values; the loop lines
//! each value prints must appear, and the printed C is compiled beside the
//! fixture source (functions renamed `s_<name>`) under gcc and clang at -O0 and
//! -O2: on every input each printed function must return what the source
//! returns, leave the same list links and globals, and make the same calls in
//! the same order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/testsink.c");

const FUNCS: &[&str] = &["walk", "reverse", "drain", "sumlist", "lastnode", "nest"];

/// The functions the fixture writes in C; `nest` is assembly, checked against `nest_c`.
const TWINS: &[&str] = &["walk", "reverse", "drain", "sumlist", "lastnode"];

const PRELUDE: &str = "#include <stdbool.h>\n#include <string.h>\n#define TESTSINK_NO_MAIN\n";

/// Runs each printed function and its source twin on equal inputs and compares
/// the result, the call log, the globals and the list links they leave.
const MAIN: &str = r#"
static int bad;
struct run { long ret; long log[64]; int n; long *tab; int next[4]; };
static long t0[8], t1[8];
static void fill(long *t) { for (int i = 0; i < 8; i++) t[i] = 10 + i * 3; }
static void build(struct node *a, int len, int neg) {
  for (int i = 0; i < 4; i++) { a[i].next = i + 1 < len ? &a[i + 1] : 0; a[i].val = i + 1; }
  if (neg >= 0) a[neg].val = -5;
}
static void take(struct run *r, long ret, struct node *a, long *mine) {
  r->ret = ret; r->n = norder; memcpy(r->log, order, sizeof order);
  r->tab = table == mine ? 0 : table;
  for (int i = 0; i < 4; i++) r->next[i] = a[i].next ? (int)(a[i].next - a) : -1;
}
static void same(const char *what, int len, int arg, struct run *g, struct run *w) {
  if (g->ret != w->ret || g->n != w->n || memcmp(g->log, w->log, g->n * sizeof(long)) || g->tab != w->tab
      || memcmp(g->next, w->next, sizeof g->next)) {
    printf("%s(len %d, %d): %ld after %d calls, want %ld after %d\n", what, len, arg, g->ret, g->n, w->ret, w->n);
    bad++;
  }
}
/* `pos` turns a returned node into its index so both runs compare. */
#define RUN(name, len, neg, arg, pos, ...) do { \
    struct run g, w; struct node a[4]; \
    build(a, len, neg); fill(t0); table = arg < 0 ? 0 : t0; norder = 0; \
    { long r = (long)name(__VA_ARGS__); take(&g, pos, a, t0); } \
    build(a, len, neg); fill(t1); table = arg < 0 ? 0 : t1; norder = 0; \
    { long r = (long)s_##name(__VA_ARGS__); take(&w, pos, a, t1); } \
    same(#name, len, arg, &g, &w); \
  } while (0)
#define IDX(r) ((r) ? (long)((struct node *)(r) - a) : -1L)
int main(void) {
  for (int n = 0; n <= 8; n++)
    for (int s = -1; s <= 3; s++) {
      ntab = n; swap_at = s;
      RUN(walk, 0, -1, n, r);
    }
  ntab = 4; swap_at = -1;
  RUN(walk, 0, -1, -1, r);
  for (int len = 0; len <= 4; len++)
    RUN(reverse, len, -1, 0, IDX(r), len ? a : 0);
  for (int len = 1; len <= 4; len++) {
    RUN(drain, len, -1, 0, r, a);
    RUN(sumlist, len, -1, 0, r, a);
    for (int neg = -1; neg < len; neg++)
      RUN(lastnode, len, neg, 0, r, a);
  }
  static const int D[][5] = {{2, -1, 5, -3, 0}, {-4, 0, 0, 0, 0}, {1, 2, 3, 4, 5}};
  for (int j = 0; j < 3; j++)
    for (int n = 0; n <= 4; n++)
      if (nest(D[j], n) != nest_c(D[j], n)) {
        printf("nest(%d, %d): %d, want %d\n", j, n, nest(D[j], n), nest_c(D[j], n));
        bad++;
      }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["off"], "walk", "      while( true ) {"),
    (&["on"], "walk", "  while (v3 > (int)v2) {"),
    (&["off"], "reverse", "    while( true ) {"),
    (&["on"], "reverse", "  while (v1) {"),
    (&["on", "off"], "sumlist", "    if (!a0) break;"),
    (&["on", "off"], "nest", "    v2 += 1;"),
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
    for name in TWINS {
        src = src.replace(&format!(" {name}("), &format!(" s_{name}(")).replace(&format!("*{name}("), &format!("*s_{name}("));
    }
    src
}

#[test]
fn latch_statements_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("testsink_gcc_O2_x86_64");
    for value in ["off", "on"] {
        // headsink would run sumlist's pipelined load at its loop top; keep the latch to test here.
        let args = [
            "decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "testsink", value, "--option",
            "headsink", "off",
        ];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "testsink {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} testsink {value}, {line:?}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("testsink-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (testsink {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with testsink {value} and built by {cc} {level} computes a different \
                     value or makes its calls in another order:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
