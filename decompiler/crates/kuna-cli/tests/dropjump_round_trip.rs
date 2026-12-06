//! A loop's null test that jumps to the block the switch's `continue` arms run
//! prints in front of the switch. The gcc -O0 and -O2 images of `fd` (sparse
//! cases, a compare tree kuna re-rolls) and `fg` (dense cases, a jump table) are
//! printed with default options, and the printed C is compiled beside the
//! fixture source (functions renamed `s_<name>`) under gcc and clang at -O0 and
//! -O2: on arrays with null entries every printed function must return what the
//! source returns. A printed `fd` that drops the null test reads through the
//! null entry.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/dropjump.c");

const FUNCS: &[&str] = &["fd", "fg"];

const PRELUDE: &str = "#include <stdbool.h>\n#include <stdio.h>\n#define DROPJUMP_NO_MAIN\n";

/// Calls each printed function and its source twin through prototype-less
/// pointers on the same arrays and compares the results.
const MAIN: &str = r#"
#define F(f) ((long (*)())(void (*)())f)
static int bad;
static void same(const char *what, int k, long got, int want) {
  if ((int)got != want) {
    printf("%s on array %d: %ld, want %d\n", what, k, got, want);
    bad++;
  }
}
int main(void) {
  struct item t[8], d10 = {10, 0}, d200 = {200, 0}, d3000 = {3000, 0}, d40000 = {40000, 0};
  for (int i = 0; i < 8; i++) { t[i].type = i; t[i].val = 0; }
  struct item *fd_in[][3] = {{&d10, NULL, &d200}, {NULL}, {&d3000, &d40000}, {&d10, &d3000}};
  int fd_n[] = {3, 1, 2, 2};
  struct item *fg_in[][3] = {{&t[0], NULL, &t[1]}, {NULL}, {&t[2], &t[7]}, {&t[5], NULL, &t[6]}, {&t[0], &t[2], &t[5]}};
  int fg_n[] = {3, 1, 2, 3, 3};
  for (int k = 0; k < 4; k++) same("fd", k, F(fd)(fd_in[k], fd_n[k]), s_fd(fd_in[k], fd_n[k]));
  for (int k = 0; k < 5; k++) same("fg", k, F(fg)(fg_in[k], fg_n[k]), s_fg(fg_in[k], fg_n[k]));
  return bad != 0;
}
"#;

/// The source with every fixture function renamed `s_<name>`.
fn reference() -> String {
    let mut src = SOURCE.to_string();
    for name in FUNCS {
        src = src.replace(&format!(" {name}("), &format!(" s_{name}("));
    }
    src
}

#[test]
fn a_null_test_before_a_switch_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    for image in ["O0", "O2"] {
        let path = common::fixture(&format!("dropjump_gcc_{image}_x86_64"));
        let (text, err, rc) = common::run_kuna(&["decompile-all", path.as_str(), "--functions", funcs.as_str()]);
        assert_eq!(rc, 0, "{image}: {err}");
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("dropjump-{image}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C ({image} image):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the {image} image printed and built by {cc} {level} returns another value or faults:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
