//! (kuna `tailelse`) An if/else ending a function whose arms gcc gives their
//! own returns. The gcc -O2 image is printed with the option on and off; the
//! lines each value prints must appear, and the printed C is compiled beside
//! the fixture source (validate renamed `s_validate`) under gcc and clang at
//! -O0 and -O2: on every input the printed function must return what the
//! source returns and leave the same state.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/tailelse.c");

const PRELUDE: &str = "#define TAILELSE_NO_MAIN\n";

/// Runs the printed function and its source twin on the same states.
const MAIN: &str = r#"
int main(void) {
  static const int W[] = {0, 1, 4, 5, -1, 0x7ffffffb};
  static const int M[] = {0, 1, -3};
  int bad = 0;
  for (unsigned i = 0; i < sizeof W / sizeof W[0]; i++)
    for (unsigned j = 0; j < sizeof M / sizeof M[0]; j++)
      for (int check = 0; check < 3; check++) {
        struct state g = {W[i], M[j]}, w = {W[i], M[j]};
        int got = validate((void *)&g, check), want = s_validate(&w, check);
        if (got != want || g.wrap != w.wrap || g.mode != w.mode) {
          printf("validate(%d, %d, %d): %d wrap %d, want %d wrap %d\n", W[i], M[j], check, got, g.wrap, want, w.wrap);
          bad++;
        }
      }
  return bad != 0 || (int)validate((void *)0, 1) != s_validate(0, 1);
}
"#;

/// The values that print each line of validate.
const SPELLED: &[(&[&str], &str)] = &[
    (&["on"], "  else {\n"),
    (&["off"], "    return v2;\n  }\n"),
];

#[test]
fn tail_if_else_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = SOURCE.replace(" validate(", " s_validate(");
    let path = common::fixture("tailelse_gcc_O2_x86_64");
    for value in ["on", "off"] {
        let args = ["decompile-all", path.as_str(), "--functions", "validate", "--option", "tailelse", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "tailelse {value}: {err}");
        for &(values, line) in SPELLED {
            assert_eq!(text.contains(line), values.contains(&value), "tailelse {value}, {line:?}:\n{text}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("tailelse-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (tailelse {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with tailelse {value} and built by {cc} {level} computes a different \
                     value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
