//! (kuna `looptest`) Counted pointer walks whose end gcc computes as
//! `&p[(ulong)(n - 1) + 1]` behind a guard on `n`. The gcc -O2 image is printed
//! under `proven` and `binary`; the loop lines each value prints must appear,
//! and the printed C is compiled beside the fixture source (functions renamed
//! `s_<name>`) under gcc and clang at -O0 and -O2: on every count, including
//! zero and negative ones, each printed function must leave the buffer the
//! source leaves and hand `release` the same pointers in the same order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/looptestwrap.c");

const FUNCS: &[&str] = &["fill", "fillu", "freeall", "visit"];

const PRELUDE: &str = "#include <string.h>\n#define LOOPTESTWRAP_NO_MAIN\n";

/// Runs each printed function and its source twin on the same arguments and
/// compares the buffer and the `release` log each leaves.
const MAIN: &str = r#"
static int bad;
struct run { long buf[8]; void *log[64]; int n; };
static void take(struct run *r, const long *buf) {
  memcpy(r->buf, buf, sizeof r->buf); memcpy(r->log, order, sizeof order); r->n = norder;
}
static void same(const char *what, int n, struct run *g, struct run *w) {
  if (memcmp(g->buf, w->buf, sizeof g->buf) || g->n != w->n || memcmp(g->log, w->log, g->n * sizeof(void *))) {
    printf("%s(%d): %d releases, want %d\n", what, n, g->n, w->n);
    bad++;
  }
}
#define RUN(name, n, ...) do { \
    struct run g, w; \
    memset(b, 0x55, sizeof b); norder = 0; name(__VA_ARGS__); take(&g, b); \
    memset(b, 0x55, sizeof b); norder = 0; s_##name(__VA_ARGS__); take(&w, b); \
    same(#name, n, &g, &w); \
  } while (0)
int main(void) {
  static long b[8];
  static struct tri t[4];
  void *v[4] = {b, b + 1, t, t + 1};
  for (int n = -3; n <= 6; n++) {
    RUN(fill, n, (void *)b, n);
    if (n >= 0)
      RUN(fillu, n, (void *)b, n);
    if (n <= 4) {
      RUN(freeall, n, (void *)v, n);
      RUN(visit, n, (void *)t, n);
    }
  }
  RUN(freeall, 0, 0, 2);
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["proven"], "fill", "  v1 = &a0[a1];"),
    (&["proven"], "fill", "  while (a0 < v1) {"),
    (&["binary"], "fill", "  if (a1 > 0) {"),
    (&["binary"], "fill", "    } while (a0 != v1);"),
    (&["proven"], "freeall", "  while (v2 < &a0[a1]) {"),
    (&["binary"], "freeall", "  if (1 <= a1) {"),
    (&["proven"], "fillu", "  v1 = &a0[(unsigned int)a1];"),
    (&["binary"], "fillu", "    } while (a0 != v1);"),
    (&["proven", "binary"], "visit", "  if (1 <= a1) {"),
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
fn wrapped_end_walks_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("looptestwrap_gcc_O2_x86_64");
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
                let src = common::scratch_file(&format!("looptestwrap-{value}-{cc}{level}"), "c");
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
                    "the image printed with looptest {value} and built by {cc} {level} leaves another buffer or \
                     releases other pointers:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
