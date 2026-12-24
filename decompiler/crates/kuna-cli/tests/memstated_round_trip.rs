//! A frame slot past a buffer's gap that a library call states it writes
//! (`memset(a, 0, 32)`, `__memset_chk(a, 0, n, 32)`, `__strcpy_chk(a, s, 32)`),
//! written before the call and read after it: the printed C, compiled beside
//! the fixture source (functions renamed `s_<name>`) by gcc and clang at -O0
//! and -O2, returns what the source returns for every count and string. The
//! -O0 image calls plain `memset(a, 0, n)` and `strcpy`, which state no
//! count, so only its constant-count functions are checked.
use crate::common;
use crate::common::process::Capped;
use common::process;
use std::process::Command;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/memstated.c");

const FUNCS: &[&str] = &["fill_const", "fill_short", "fill_chk", "copy_chk"];

const MAIN: &str = r#"
#include <stdio.h>
int main(void) {
  int bad = 0;
  char s[40];
  for (int x = -3; x <= 100; x += 103 / 4) {
#ifdef FILL
    for (int n = 0; n <= 32; n++) {
      if (fill_const(x, n) != s_fill_const(x, n)) { printf("fill_const(%d,%d)\n", x, n); bad++; }
      if (fill_short(x, n) != s_fill_short(x, n)) { printf("fill_short(%d,%d)\n", x, n); bad++; }
    }
#endif
#ifdef CHK
    for (int n = 0; n <= 32; n++)
      if (fill_chk(x, n) != s_fill_chk(x, n)) { printf("fill_chk(%d,%d)\n", x, n); bad++; }
    for (int len = 0; len < 32; len++) {
      memset(s, 'a' + len % 26, len);
      s[len] = 0;
      if ((char)copy_chk(x, s) != (char)s_copy_chk(x, s)) { printf("copy_chk(%d,%d)\n", x, len); bad++; }
    }
#endif
  }
  return bad != 0;
}
"#;

/// The source with every fixture function renamed `s_<name>`, `main` dropped.
fn reference() -> String {
    let mut src = SOURCE[..SOURCE.find("int main(").expect("fixture main")].to_string();
    for name in FUNCS {
        src = src.replace(&format!(" {name}("), &format!(" s_{name}("));
    }
    src
}

#[test]
fn slots_a_call_states_it_writes_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let images = [
        ("memstated_gcc_O0_x86_64", "fill_const", "FILL", &FUNCS[..2]),
        ("memstated_gcc_O2_x86_64", "copy_chk", "CHK", &FUNCS[..]),
    ];
    for (image, read, check, funcs) in images {
        let path = common::fixture(image);
        let (text, err, rc) = common::run_kuna(&["decompile-all", path.as_str()]);
        assert_eq!(rc, 0, "{image}: {err}");
        let start = text.find(&format!("// Function: {read} @")).unwrap_or_else(|| panic!("no {read}:\n{text}"));
        let body = &text[start..];
        let body = &body[..body.find("\n}").unwrap_or(body.len())];
        assert!(body.contains("[0x14];"), "{image} {read} must read the slot through the buffer:\n{body}");
        // The printed functions only; the fixture's own main is the harness's.
        let printed: String = text
            .split("// Function: ")
            .filter(|f| funcs.iter().any(|name| f.starts_with(&format!("{name} @"))))
            .map(|f| format!("// Function: {f}"))
            .collect();
        let program = format!("#define {check}\n{reference}\n{printed}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("memstated-{image}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args([
                        "-std=gnu11",
                        "-w",
                        "-fwrapv",
                        "-fno-stack-protector",
                        "-U_FORTIFY_SOURCE",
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
                    "{cc} {level} rejected the printed C ({image}):\n{}\n{printed}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the C printed for {image} and built by {cc} {level} returns another value:\n{}\n{printed}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
