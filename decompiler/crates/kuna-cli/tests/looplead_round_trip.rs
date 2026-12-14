//! (kuna `loopexitcond`) The `if (t) return;` that opens a `while( true )`
//! loop a void function ends with prints as the loop's condition.  The image
//! is printed with `loopexitcond off` and with the default; `drain`'s loop must
//! print the form each value gives, and the printed C is compiled beside the
//! fixture source (functions renamed `s_<name>`) under gcc and clang at -O0
//! and -O2: every printed function must leave the state the source leaves and
//! make as many calls.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/looplead.c");

const FUNCS: &[&str] = &["drain", "drain_count"];

const PRELUDE: &str = "#define LOOPLEAD_NO_MAIN\n#include <stdbool.h>\n";

/// Runs each printed function and its source twin from the same state and
/// compares the globals each leaves behind.
const MAIN: &str = r#"
static int bad;
static void run(const char *what, void (*f)(void), void (*g)(void), int p, int s) {
  int got[5], want[5];
  void (*fs[2])(void) = { f, g };
  int *outs[2] = { got, want };
  for (int k = 0; k < 2; k++) {
    pending = p, stops = s, handled = 0, raised = 0, calls = 0;
    fs[k]();
    int *o = outs[k];
    o[0] = pending, o[1] = stops, o[2] = handled, o[3] = raised, o[4] = calls;
  }
  for (int j = 0; j < 5; j++)
    if (got[j] != want[j]) { printf("%s (%d, %d) [%d]: %d, want %d\n", what, p, s, j, got[j], want[j]); bad++; }
}
int main(void) {
  for (int p = 0; p < 4; p++)
    for (int s = 0; s < 5; s++) {
      run("drain", drain, s_drain, p, s);
      run("drain_count", drain_count, s_drain_count, p, s);
    }
  return bad != 0;
}
"#;

/// The head of drain's loop as printed with `off` and with the default.
const HEAD: (&str, &str) = (
    "  while( true ) {\n    if ((!pending) && (!stops))\n      break;\n",
    "  while ((pending || (stops))) {\n",
);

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
fn an_opening_return_test_round_trips_as_the_loop_condition() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("looplead_gcc_O2_x86_64");
    for value in ["off", "tail"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "loopexitcond", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "loopexitcond {value}: {err}");
        let body = function(&text, "drain");
        let (want, not) = if value == "off" { HEAD } else { (HEAD.1, HEAD.0) };
        assert!(body.contains(want) && !body.contains(not), "drain loopexitcond {value}:\n{body}");
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("looplead-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (loopexitcond {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with loopexitcond {value} and built by {cc} {level} computes a different value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
