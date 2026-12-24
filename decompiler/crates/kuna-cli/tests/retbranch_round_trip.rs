//! (kuna `retbranch`) An -O0 `if` whose two arms return the same constant,
//! with a call in its condition. The gcc -O0 image is printed with the option
//! on and off; the lines each value prints must appear, and the printed C is
//! compiled beside the fixture source (check renamed `s_check`) under gcc and
//! clang at -O0 and -O2: for every argument the printed function must return
//! the source's value and call the probe exactly once.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/retbranch.c");

const PRELUDE: &str = "#include <stdio.h>\n#define RETBRANCH_NO_MAIN\n";

/// Runs the printed function and its source twin on the same arguments.
const MAIN: &str = r#"
int main(void) {
  int bad = 0;
  for (int x = -2; x < 3; x++) {
    probes = 0; long got = (long)check(x); int gp = probes;
    probes = 0; long want = s_check(x); int wp = probes;
    if (got != want || gp != 1 || wp != 1) {
      printf("check(%d) = %ld after %d probes, want %ld after %d\n", x, got, gp, want, wp);
      bad++;
    }
  }
  return bad != 0;
}
"#;

/// The values that print each line of check.
const SPELLED: &[(&[&str], &str)] = &[
    (&["on"], "  if (probe(a0))\n    return 7;\n  return 7;\n}"),
    (&["off"], "  probe(a0);\n  return 7;\n}"),
];

#[test]
fn ret_branch_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = SOURCE.replace("int check(", "int s_check(");
    let path = common::fixture("retbranch_gcc_O0_x86_64");
    for value in ["on", "off"] {
        let args = ["decompile-all", path.as_str(), "--functions", "check", "--option", "retbranch", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "retbranch {value}: {err}");
        for &(values, line) in SPELLED {
            assert_eq!(text.contains(line), values.contains(&value), "retbranch {value}, {line:?}:\n{text}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("retbranch-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (retbranch {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with retbranch {value} and built by {cc} {level} computes a different \
                     value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
