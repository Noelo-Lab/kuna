//! (kuna `testsink step`) A latch that tests a loop counter before stepping it
//! tests the stepped value. The gcc -O2 image is printed under `step` and `on`;
//! the loop lines each value prints must appear, and the printed C is compiled
//! beside the fixture source (functions renamed `s_<name>`) under gcc and clang
//! at -O0 and -O2: on every input each printed function must return what the
//! source returns, leave the same bytes, and make the same calls in the same
//! order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/teststep.c");

const FUNCS: &[&str] = &["bits", "qrm10", "drain", "poll", "spin"];

const PRELUDE: &str = "#include <stdbool.h>\n#include <string.h>\n#define TESTSTEP_NO_MAIN\n";

/// Runs each printed function and its source twin on equal inputs and compares
/// the result, the call log and the bytes they leave.
const MAIN: &str = r#"
static int bad;
struct run { long ret; long log[64]; int n; unsigned char b[8]; };
static void take(struct run *r, long ret, const unsigned char *b) {
  r->ret = ret; r->n = norder; memcpy(r->log, order, sizeof order);
  memset(r->b, 0, sizeof r->b);
  if (b) memcpy(r->b, b, sizeof r->b);
}
static void same(const char *what, long arg, struct run *g, struct run *w) {
  if (g->ret != w->ret || g->n != w->n || memcmp(g->log, w->log, g->n * sizeof(long)) || memcmp(g->b, w->b, 8)) {
    printf("%s(%ld): %ld after %d calls, want %ld after %d\n", what, arg, g->ret, g->n, w->ret, w->n);
    bad++;
  }
}
int main(void) {
  static const unsigned int C[] = {0, 1, 0x80000000u, 0x12345678u, 0xffffffffu};
  for (int j = 0; j < 5; j++) {
    struct run g, w;
    norder = 0; bits(C[j]); take(&g, 0, 0);
    norder = 0; s_bits(C[j]); take(&w, 0, 0);
    same("bits", C[j], &g, &w);
  }
  static const unsigned char B[][8] = {{0}, {1, 2, 3, 4, 5, 6, 7, 8}, {255, 255, 255, 255, 255, 255, 255, 255}};
  for (int j = 0; j < 3; j++) {
    struct run g, w; unsigned char b1[8], b2[8];
    memcpy(b1, B[j], 8); memcpy(b2, B[j], 8);
    norder = 0; take(&g, (long)qrm10(b1), b1);
    norder = 0; take(&w, (long)s_qrm10(b2), b2);
    same("qrm10", j, &g, &w);
  }
  long a[6] = {4, -1, 7, 2, 9, 3};
  for (unsigned int n = 0; n <= 6; n++) {
    struct run g, w;
    norder = 0; take(&g, (long)drain(a, n), 0);
    norder = 0; take(&w, (long)s_drain(a, n), 0);
    same("drain", n, &g, &w);
  }
  for (int t = 0; t <= 4; t++)
    for (int r = -1; r <= 6; r++) {
      struct run g, w;
      ready_at = r;
      norder = 0; take(&g, (long)(int)poll(t), 0);
      norder = 0; take(&w, (long)s_poll(t), 0);
      same("poll", t * 10 + r, &g, &w);
      norder = 0; take(&g, (long)(int)spin(t), 0);
      norder = 0; take(&w, (long)s_spin(t), 0);
      same("spin", t * 10 + r, &g, &w);
    }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["step"], "bits", "  while (v1 != -1) {"),
    (&["on"], "bits", "  } while (v2);"),
    (&["step"], "qrm10", "  while (&a0[-1] != v1) {"),
    (&["on"], "qrm10", "    v3 = a0 != v1;"),
    (&["step"], "drain", "    } while (v3 != &a0[-1]);"),
    (&["on"], "drain", "      v3 = v2 != a0;"),
    (&["on", "step"], "poll", "    if (ready()) break;"),
    (&["on", "step"], "spin", "    v1 = a0 != 0;"),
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
fn stepped_latch_tests_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("teststep_gcc_O2_x86_64");
    for value in ["step", "on"] {
        // forstep wide would print the stepped loops as for; the spellings pin the binary's order
        let args = [
            "decompile-all",
            path.as_str(),
            "--functions",
            funcs.as_str(),
            "--option",
            "testsink",
            value,
            "--option",
            "forstep",
            "mid",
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
                let src = common::scratch_file(&format!("teststep-{value}-{cc}{level}"), "c");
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
