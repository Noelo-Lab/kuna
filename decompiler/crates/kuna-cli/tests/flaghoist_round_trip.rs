//! (kuna `flaghoist`) A flag that gcc clears separately on each failed test
//! of a two-operand `&&`. The gcc -Os image is printed with the option on and
//! off; the lines each value prints must appear, and the printed C is compiled
//! beside the fixture source (detect renamed `s_detect`) under gcc and clang
//! at -O0 and -O2: on every input the printed function must leave the same
//! device state and global as the source.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/flaghoist.c");

const PRELUDE: &str = "#include <stdbool.h>\n#include <stdio.h>\n#define FLAGHOIST_NO_MAIN\n";

/// Runs the printed function and its source twin on the same devices.
const MAIN: &str = r#"
int main(void) {
  static const int T[] = {0, 1, 2, -1};
  static const int A[] = {0, 1, 0x70, 0x71, 0x76};
  int bad = 0;
  for (unsigned i = 0; i < sizeof T / sizeof T[0]; i++)
    for (unsigned j = 0; j < sizeof A / sizeof A[0]; j++)
      for (int c = 0; c < 4; c++) {
        struct dev g = {T[i], A[j]}, w = {T[i], A[j]};
        int gc, wc;
        calls = c; detect((void *)&g); gc = calls;
        calls = c; s_detect(&w); wc = calls;
        if (g.type != w.type || g.addr != w.addr || gc != wc) {
          printf("detect(%d, %d, %d): addr %d calls %d, want addr %d calls %d\n", T[i], A[j], c, g.addr, gc, w.addr, wc);
          bad++;
        }
      }
  return bad != 0;
}
"#;

/// The values that print each line of detect.
const SPELLED: &[(&[&str], &str)] = &[
    (&["on"], "  if ((*a0 == 1) && (!a0[1])) {"),
    (&["off"], "  else if (a0[1]) // branch-flip\n"),
];

#[test]
fn flag_hoist_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = SOURCE.replace(" detect(", " s_detect(");
    let path = common::fixture("flaghoist_gcc_Os_x86_64");
    for value in ["on", "off"] {
        let args = ["decompile-all", path.as_str(), "--functions", "detect", "--option", "flaghoist", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "flaghoist {value}: {err}");
        for &(values, line) in SPELLED {
            assert_eq!(text.contains(line), values.contains(&value), "flaghoist {value}, {line:?}:\n{text}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("flaghoist-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (flaghoist {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with flaghoist {value} and built by {cc} {level} computes a different \
                     value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
