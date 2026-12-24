//! A slot written before an indexed store into its array, past the array's
//! first four elements, and read after the store reads what the store left:
//! the gcc -O0 and -O2 images print the read through the array, and the
//! printed C is compiled beside the fixture source (functions renamed
//! `s_<name>`) under gcc and clang at -O0 and -O2: for every index each printed
//! function must return what the source returns.
use crate::common;
use crate::common::process::Capped;
use common::process;
use std::process::Command;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/guardwin.c");

const FUNCS: &[&str] = &["near_slot", "far_slot", "far_loop", "wide_loop"];

const MAIN: &str = r#"
#include <stdio.h>
int main(void) {
  int bad = 0;
  for (int k = 0; k < 8; k++) {
    if (near_slot(k + 40, k) != s_near_slot(k + 40, k)) { printf("near_slot(%d)\n", k); bad++; }
    if (far_slot(k + 40, k) != s_far_slot(k + 40, k)) { printf("far_slot(%d)\n", k); bad++; }
    if (far_loop(k + 40, k + 1) != s_far_loop(k + 40, k + 1)) { printf("far_loop(%d)\n", k); bad++; }
  }
  for (int n = 0; n <= 16; n++)
    if (wide_loop(n + 40, n) != s_wide_loop(n + 40, n)) { printf("wide_loop(%d)\n", n); bad++; }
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
fn far_slots_after_an_indexed_store_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(
        !compilers.is_empty(),
        "the round trip requires a C compiler"
    );
    let reference = reference();
    for image in ["guardwin_gcc_O0_x86_64", "guardwin_gcc_O2_x86_64"] {
        let path = common::fixture(image);
        let (text, err, rc) = common::run_kuna(&["decompile-all", path.as_str()]);
        assert_eq!(rc, 0, "{image}: {err}");
        for (name, slot) in [("far_slot", 7), ("far_loop", 6), ("wide_loop", 9)] {
            let start = text
                .find(&format!("// Function: {name} @"))
                .unwrap_or_else(|| panic!("no {name}:\n{text}"));
            let body = &text[start..];
            let body = &body[..body.find("\n}").unwrap_or(body.len())];
            let ret = body
                .lines()
                .find(|l| l.starts_with("  return "))
                .unwrap_or("");
            assert!(
                ret.starts_with("  return v") && ret.ends_with(&format!("[{slot}];")),
                "{image} {name} must read slot {slot} through the array:\n{body}"
            );
        }
        let program = format!("{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("guardwin-{image}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args([
                        "-std=gnu11",
                        "-w",
                        "-fwrapv",
                        "-fno-stack-protector",
                        level,
                        "-o",
                        exe.to_str().unwrap(),
                        src.to_str().unwrap(),
                    ])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C ({image}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe)
                    .capped_output()
                    .expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the C printed for {image} and built by {cc} {level} returns another value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
