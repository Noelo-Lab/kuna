//! (kuna `looptest`) Counted walks whose end gcc computes as
//! `&p[(ulong)(n - 1) * k + k]` or `&p[(ulong)(n - 1) + 1]` behind a guard that
//! the printed bound only matches as a scaled or recast count. The gcc -O2 image
//! is printed under `proven` and `binary`; the loop lines each value prints must
//! appear, and the printed C is compiled beside the fixture source (functions
//! renamed `s_<name>`) under gcc and clang at -O0 and -O2: on every count,
//! including zero and negative ones, each printed function must hand `release`
//! the same pointers in the same order, sum the same total, leave the same
//! buffer and find the same session as the source.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/looptestcount.c");

const FUNCS: &[&str] = &["find", "tally", "sum", "clear"];

const PRELUDE: &str = "#include <string.h>\n#define LOOPTESTCOUNT_NO_MAIN\n";

/// The printed functions read `sessions` as the `int *` the image shows.
const PRINTED_OPEN: &str = "#define sessions ((int *)sessions)\n";
const PRINTED_CLOSE: &str = "#undef sessions\n";

/// Runs each printed function and its source twin on the same arguments and
/// compares what each leaves.
const MAIN: &str = r#"
static int bad;
struct run { void *buf[8]; void *log[64]; int n; int total; void *ret; };
static void take(struct run *r, void **buf, void *ret) {
  memcpy(r->buf, buf, sizeof r->buf); memcpy(r->log, order, sizeof order); r->n = norder;
  r->total = total; r->ret = ret;
}
static void same(const char *what, int n, struct run *g, struct run *w) {
  if (memcmp(g->buf, w->buf, sizeof g->buf) || g->n != w->n || memcmp(g->log, w->log, g->n * sizeof(void *))
      || g->total != w->total || g->ret != w->ret) {
    printf("%s(%d): %d releases, want %d; total %d, want %d\n", what, n, g->n, w->n, g->total, w->total);
    bad++;
  }
}
static struct sess s[8];
static struct pair p[8];
static void *v[8];
static void reset(void) {
  for (int i = 0; i < 8; i++) { s[i].used = i % 3 != 1; s[i].id = 10 + i; p[i].a = i; p[i].c = 3 * i; v[i] = &p[i]; }
  norder = 0; total = 0;
}
#define RUN(name, n, ...) do { \
    struct run g, w; void *r; \
    reset(); r = (void *)(long)name(__VA_ARGS__); take(&g, v, r); \
    reset(); r = (void *)(long)s_##name(__VA_ARGS__); take(&w, v, r); \
    same(#name, n, &g, &w); \
  } while (0)
#define RUNV(name, n, ...) do { \
    struct run g, w; \
    reset(); name(__VA_ARGS__); take(&g, v, 0); \
    reset(); s_##name(__VA_ARGS__); take(&w, v, 0); \
    same(#name, n, &g, &w); \
  } while (0)
int main(void) {
  sessions = s;
  for (int n = -3; n <= 8; n++) {
    nsessions = n;
    RUN(find, n, 10 + 2);
    RUN(find, n, 10 + 7);
    RUN(find, n, 99);
    RUNV(tally, n, (void *)s, n);
    RUNV(sum, n, (void *)p, n);
    if (n >= 0)
      RUNV(clear, n, (void *)v, n);
  }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["proven"], "find", "  while (v1 < &sessions[(long)nsessions * 0x3a]) {"),
    (&["binary"], "find", "  if (1 <= nsessions) {"),
    (&["proven"], "tally", "  v1 = &a0[(long)a1 * 0x3a];"),
    (&["proven"], "tally", "  while (a0 < v1) {"),
    (&["binary"], "tally", "  if (1 <= a1) {"),
    (&["proven"], "sum", "  v2 = &a0[(long)a1 * 3];"),
    (&["binary"], "sum", "  if (a1 > 0) {"),
    (&["proven"], "clear", "  while (v1 < &a0[(unsigned int)a1]) {"),
    (&["binary"], "clear", "  if (a1) {"),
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
        src = src.replace(&format!("*{name}("), &format!("*s_{name}("));
    }
    src
}

#[test]
fn guard_pinned_counts_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("looptestcount_gcc_O2_x86_64");
    for value in ["binary", "proven"] {
        // forstep wide would print the counted loops as for; the spellings pin the binary's order
        let args = [
            "decompile-all",
            path.as_str(),
            "--functions",
            funcs.as_str(),
            "--option",
            "looptest",
            value,
            "--option",
            "forstep",
            "mid",
        ];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "looptest {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} looptest {value}, {line:?}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{PRINTED_OPEN}{text}\n{PRINTED_CLOSE}{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("looptestcount-{value}-{cc}{level}"), "c");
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
                    "the image printed with looptest {value} and built by {cc} {level} releases other pointers, \
                     sums another total or finds another session:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
