//! (kuna `nestedexit`) A nested loop whose exit gcc threads to the enclosing
//! loop's head. The gcc -O0 image (firstword built at -O2) is printed with the
//! option on and off; the lines each value prints must appear, and the printed
//! C is compiled beside the fixture source (firstword renamed `s_firstword`)
//! under gcc and clang at -O0 and -O2: on every input the printed function
//! must return what the source returns and leave the same globals.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/nestedexit.c");

const PRELUDE: &str = "#include <stdbool.h>\n#define NESTEDEXIT_NO_MAIN\n";

/// Runs the printed function and its source twin on the same feed.
const MAIN: &str = r#"
int main(void) {
  static const char *F[] = {"", "a", "  \n x y\nab", "c d.\n\n\t c", "  .\nk", "x\ny\n  \tz q.", "z", " z.\nz"};
  static const char *K[] = {"a", "x", "z", "c", "k", "ab", ""};
  int bad = 0;
  for (unsigned i = 0; i < sizeof F / sizeof F[0]; i++)
    for (unsigned j = 0; j < sizeof K / sizeof K[0]; j++) {
      int got, want, gs, ws;
      const char *gf, *wf;
      feed = F[i]; seen = -7; got = firstword(K[j]); gs = seen; gf = feed;
      feed = F[i]; seen = -7; want = s_firstword(K[j]); ws = seen; wf = feed;
      if (got != want || gs != ws || gf != wf) {
        printf("firstword(%u, %s): %d seen %d, want %d seen %d\n", i, K[j], got, gs, want, ws);
        bad++;
      }
    }
  return bad != 0;
}
"#;

/// The values that print each line of firstword.
const SPELLED: &[(&[&str], &str)] = &[
    (&["on"], "  } while (strcmp(a0,s2));"),
    (&["on"], "        if (!v1) goto label_1270;"),
    (&["off"], "          goto label_12de;"),
    (&["off"], "  goto label_1270;"),
];

#[test]
fn nested_loop_exit_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = SOURCE.replace(" firstword(", " s_firstword(");
    let path = common::fixture("nestedexit_gcc_O0_x86_64");
    for value in ["on", "off"] {
        let args = ["decompile-all", path.as_str(), "--functions", "firstword", "--option", "nestedexit", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "nestedexit {value}: {err}");
        for &(values, line) in SPELLED {
            assert_eq!(text.contains(line), values.contains(&value), "nestedexit {value}, {line:?}:\n{text}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("nestedexit-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (nestedexit {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with nestedexit {value} and built by {cc} {level} computes a different \
                     value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
