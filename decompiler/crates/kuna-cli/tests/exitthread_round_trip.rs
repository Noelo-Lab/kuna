//! (kuna `exitthread`) A loop exit gcc sent past the code after the loop, or
//! gave its own copy of that code, goes back through it. The gcc -O2 image is
//! printed under `off` and `on`; the loop lines each value prints must appear,
//! and the printed C is compiled beside the fixture source (functions renamed
//! `s_<name>`) under gcc and clang at -O0 and -O2: on every input each printed
//! function must return what the source returns, make the same calls in the
//! same order and leave the same globals, or fail the same way.
//! `loopexitcond tail` keeps `reap`'s loop exit tests as structured, so the
//! lines read exitthread's change alone.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/exitthread.c");

const FUNCS: &[&str] = &["readahead", "pump", "reap", "fill"];

const PRELUDE: &str = "#include <stdbool.h>\n#include <string.h>\n#define EXITTHREAD_NO_MAIN\n";

/// Runs each printed function and its source twin on the same feed and
/// compares the result, the call log and the globals each leaves, and whether
/// it left through `read_error`.
const MAIN: &str = r#"
static int bad;
struct run { long ret; int log[64]; int n; const char *feed; int slots[4]; unsigned insize; unsigned long bytes_in; unsigned char inbuf[16]; int jumped; };
static void take(struct run *r, long ret, int jumped) {
  r->ret = ret; r->n = norder; memcpy(r->log, order, sizeof order); r->feed = feed;
  memcpy(r->slots, slots, sizeof slots); r->insize = insize; r->bytes_in = bytes_in;
  memcpy(r->inbuf, inbuf, sizeof inbuf); r->jumped = jumped;
}
static void same(const char *what, int k, struct run *g, struct run *w) {
  if (g->ret != w->ret || g->n != w->n || memcmp(g->log, w->log, sizeof g->log) || g->feed != w->feed
      || memcmp(g->slots, w->slots, sizeof g->slots) || g->insize != w->insize || g->bytes_in != w->bytes_in
      || memcmp(g->inbuf, w->inbuf, sizeof g->inbuf) || g->jumped != w->jumped) {
    printf("%s #%d: %ld after %d calls, want %ld after %d\n", what, k, g->ret, g->n, w->ret, w->n);
    bad++;
  }
}
static void reset(const char *f) {
  norder = 0; memset(order, 0, sizeof order); feed = f; insize = 99; bytes_in = 5; memset(inbuf, 0, sizeof inbuf);
  for (int i = 0; i < 4; i++) slots[i] = i + 1;
}
#define RUN(name, f, k, ...) do { \
    struct run g, w; volatile long ret = 0; volatile int j = 0; \
    reset(f); if (setjmp(fail_jmp)) j = 1; else ret = (int)name(__VA_ARGS__); take(&g, ret, j); \
    ret = 0; j = 0; \
    reset(f); if (setjmp(fail_jmp)) j = 1; else ret = (int)s_##name(__VA_ARGS__); take(&w, ret, j); \
    same(#name, k, &g, &w); \
  } while (0)
int main(void) {
  static const char *F[] = {"", "\x01", "\x02\x03", "\x07\x0f\x1f\x0e", "!", "\x05!", "\x03\x04\x00", "\x0f\x0f\x0f\x0f\x0f",
                            "\x02\x01\x04\x03", "\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01"};
  int k = 0;
  for (long e = 0; e < 12; e++)
    for (limit = -1; limit < 8; limit++, k++)
      RUN(readahead, "", k, e);
  for (long n = -1; n < 10; n++)
    for (limit = -1; limit < 8; limit++, k++)
      RUN(pump, "", k, n);
  for (unsigned i = 0; i < sizeof F / sizeof F[0]; i++) {
    for (int fd = 0; fd < 4; fd++, k++)
      RUN(reap, F[i], k, &slots[fd]);
    for (int eof = 0; eof < 2; eof++, k++)
      RUN(fill, F[i], k, eof);
  }
  return bad != 0;
}"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["on"], "readahead", "      if (a0 == v1) break;"),
    (&["off"], "readahead", "      if (a0 == v1)\n        return 0;"),
    (&["off", "on"], "pump", "  } while (!v2);"),
    (&["on"], "reap", "    if (*a0 == v1) break;"),
    (&["off"], "reap", "    if (*a0 == v1) {\n      mask(2);"),
    (&["on"], "fill", "    if (!v2) break;"),
    (&["on"], "fill", "  if (insize) {"),
    (&["off"], "fill", "    if (!v2) {\n      v3 = (unsigned long)insize;"),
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
fn threaded_loop_exits_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("exitthread_gcc_O2_x86_64");
    for value in ["off", "on"] {
        let args = [
            "decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "exitthread", value,
            "--option", "loopexitcond", "tail",
        ];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "exitthread {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} exitthread {value}, {line:?}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("exitthread-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (exitthread {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with exitthread {value} and built by {cc} {level} computes a different \
                     value, makes its calls in another order or leaves another state:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
