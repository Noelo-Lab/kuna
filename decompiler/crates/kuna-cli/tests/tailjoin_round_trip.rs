//! (kuna `tailjoin`) A store gcc copied into the call path of an `if`. The
//! gcc -O2 image is printed with the option on and off; the lines each value
//! prints must appear, and the printed C is compiled beside the fixture
//! source (reset renamed `s_reset`) under gcc and clang at -O0 and -O2: from
//! every starting state the printed function must leave the same globals as
//! the source.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/tailjoin.c");

const PRELUDE: &str = "#include <stdio.h>\n#define TAILJOIN_NO_MAIN\n";

/// Runs the printed function and its source twin from the same states.
const MAIN: &str = r#"
int main(void) {
  int bad = 0;
  for (int t = 0; t < 2; t++)
    for (int d = 0; d < 3; d++) {
      void *gt, *wt;
      int gd, wd;
      table = t ? (void *)&bad : 0; disposed = d; reset(); gt = table; gd = disposed;
      table = t ? (void *)&bad : 0; disposed = d; s_reset(); wt = table; wd = disposed;
      if (gt != wt || gd != wd) {
        printf("reset(%d, %d): table %p disposed %d, want %p %d\n", t, d, gt, gd, wt, wd);
        bad++;
      }
    }
  return bad != 0;
}
"#;

/// The values that print each line of reset.
const SPELLED: &[(&[&str], &str)] = &[
    (&["on"], "  if (table)\n    dispose(table);\n  table = 0;\n}"),
    (&["off"], "    table = 0;\n    return;\n  }\n"),
];

#[test]
fn tail_join_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = SOURCE.replace(" reset(", " s_reset(");
    let path = common::fixture("tailjoin_gcc_O2_x86_64");
    for value in ["on", "off"] {
        let args = ["decompile-all", path.as_str(), "--functions", "reset", "--option", "tailjoin", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "tailjoin {value}: {err}");
        for &(values, line) in SPELLED {
            assert_eq!(text.contains(line), values.contains(&value), "tailjoin {value}, {line:?}:\n{text}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("tailjoin-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (tailjoin {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with tailjoin {value} and built by {cc} {level} computes a different \
                     value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
