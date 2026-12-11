//! (kuna `looptest`) Loop guards gcc folds into a short-circuit condition,
//! `if (p && (v = *p, v)) do ... while (v);` and `if (!p || n <= 0) return 0;`.
//! The gcc -O2 image is printed under `proven` and `binary`; the lines each
//! value prints must appear, and the printed C is compiled beside the fixture
//! source (functions renamed `s_<name>`) under gcc and clang at -O0 and -O2:
//! for null, empty and non-empty lists and every count, each printed function
//! must return what the source returns and log the same values with `use`.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/looptestsplit.c");

const FUNCS: &[&str] = &["walk_all", "sum_list", "tail_walk"];

const PRELUDE: &str = "#include <string.h>\n#define LOOPTESTSPLIT_NO_MAIN\n";

/// Calls each printed function and its source twin with the same lists and
/// compares the result and the `use` log.
const MAIN: &str = r#"
static int bad;
#define CHECK(what, call, twin) do { int n0 = nseen; long r1 = (call); int n1 = nseen; long s1[64]; memcpy(s1, seen, sizeof seen); \
    nseen = n0; long r2 = (twin); if (r1 != r2 || n1 != nseen || memcmp(s1, seen, sizeof seen)) { printf("%s: %ld/%d want %ld/%d\n", what, r1, n1, r2, nseen); bad++; } } while (0)
int main(void) {
  static const char *x[] = {"p", "q", "r", 0}, *e[] = {0};
  const char **opts[] = {0, e, x};
  long l[4] = {5, -2, 7, 1};
  for (int i = 0; i < 27; i++) {
    names_a = opts[i % 3]; names_b = opts[i / 3 % 3]; names_c = opts[i / 9];
    CHECK("walk_all", (walk_all(), 0), (s_walk_all(), 0));
  }
  for (int k = -2; k <= 3; k++)
    for (int j = 0; j < 3; j++) {
      CHECK("tail_walk", (tail_walk((void *)opts[j], k), 0), (s_tail_walk(opts[j], k), 0));
      CHECK("sum_list", sum_list(j ? (void *)l : 0, k + 1), s_sum_list(j ? l : 0, k + 1));
    }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["proven"], "walk_all", "\n  if (names_a) {\n    v4 = *names_a;"),
    (&["proven"], "walk_all", "\n    while (v4) {"),
    (&["binary"], "walk_all", "\n  if ((names_a) && (v4 = *names_a, v4)) {"),
    (&["proven"], "sum_list", "\n  if (!a0)\n    return 0;"),
    (&["proven"], "sum_list", "\n  while (a0 < v1) {"),
    (&["binary"], "sum_list", "\n  if ((a0 == NULL) || (a1 <= 0))"),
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
fn short_circuit_loop_guards_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("looptestsplit_gcc_O2_x86_64");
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
                let src = common::scratch_file(&format!("looptestsplit-{value}-{cc}{level}"), "c");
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
                    "the image printed with looptest {value} and built by {cc} {level} returns another value \
                     or logs other values:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
