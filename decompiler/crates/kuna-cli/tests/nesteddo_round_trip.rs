//! (kuna `loopexitcond`) A retry, an inner `do` loop of one call inside an
//! outer `do` loop whose only other block tests the same result, prints as
//! one loop, `do { x = call(); } while (x == a || x == b);`. The gcc -O0 and
//! -O2 images are printed under `on` and `off`; the loop lines each value
//! prints must appear, and the printed C is compiled beside the fixture
//! source (functions renamed `s_<name>`) under gcc and clang at -O0 and -O2:
//! on every input each printed function must return what the source returns
//! and make the same calls with the same arguments in the same order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/nesteddo.c");

const FUNCS: &[&str] = &["retry", "retry_upto", "retry_count"];

const PRELUDE: &str = "#include <string.h>\n#define NESTEDDO_NO_MAIN\n";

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
static const int S[][8] = {
  {1}, {-11, 3}, {-4, 2}, {-11, -4, -11, 9}, {-4, -4, 7, -11}, {-11, 5, -11, 6}, {2, -11, -4, 1}, {-5, 8},
};
int main(void) {
  for (int row = 0; row < (int)(sizeof S / sizeof S[0]); row++) {
    RUN(retry, row, row + 1);
    RUN(retry_upto, row, row + 2, 5);
    RUN(retry_upto, row, row + 3, -4);
    RUN(retry_count, row, row + 4);
  }
  return bad != 0;
}
"#;

/// The fixture, the values that print each line of a function.
const SPELLED: &[(&str, &[&str], &str, &str)] = &[
    ("nesteddo_gcc_O0_x86_64", &["on"], "retry", "  } while (v1 == -0xb || v1 == -4);"),
    ("nesteddo_gcc_O0_x86_64", &["off"], "retry", "    } while (v1 == -0xb);"),
    ("nesteddo_gcc_O2_x86_64", &["on"], "retry", "  } while (v1 == -0xb || v1 == -4);"),
    ("nesteddo_gcc_O2_x86_64", &["off"], "retry", "    } while (v1 == -0xb);"),
    ("nesteddo_gcc_O0_x86_64", &["on", "off"], "retry_upto", "  } while (v1 == a1);"),
    ("nesteddo_gcc_O2_x86_64", &["on", "off"], "retry_upto", "  } while (v1 == a1);"),
    ("nesteddo_gcc_O0_x86_64", &["on", "off"], "retry_count", "      seen += 1;"),
    ("nesteddo_gcc_O2_x86_64", &["on", "off"], "retry_count", "      seen += 1;"),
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
fn retries_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    for fixture in ["nesteddo_gcc_O0_x86_64", "nesteddo_gcc_O2_x86_64"] {
        let path = common::fixture(fixture);
        for value in ["off", "on"] {
            let args =
                ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "loopexitcond", value];
            let (text, err, rc) = common::run_kuna(&args);
            assert_eq!(rc, 0, "{fixture} loopexitcond {value}: {err}");
            for &(image, values, name, line) in SPELLED.iter().filter(|s| s.0 == fixture) {
                let body = function(&text, name);
                assert_eq!(
                    body.contains(line),
                    values.contains(&value),
                    "{image} {name} loopexitcond {value}, {line:?}:\n{body}"
                );
            }
            let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
            for cc in &compilers {
                for level in ["-O0", "-O2"] {
                    let src = common::scratch_file(&format!("nesteddo-{fixture}-{value}-{cc}{level}"), "c");
                    let exe = src.with_extension("exe");
                    std::fs::write(&src, &program).unwrap();
                    let out = Command::new(cc)
                        .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                        .args(common::CC_GCC15_DEMOTE)
                        .capped_output()
                        .expect("spawn the C compiler");
                    assert!(
                        out.status.success(),
                        "{cc} {level} rejected the printed C ({fixture}, loopexitcond {value}):\n{}\n{text}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                    let run = Command::new(&exe).capped_output().expect("run the round trip");
                    assert!(
                        run.status.success(),
                        "{fixture} printed with loopexitcond {value} and built by {cc} {level} computes a different \
                         value or makes its calls in another order:\n{}\n{text}",
                        String::from_utf8_lossy(&run.stdout)
                    );
                }
            }
        }
    }
}
