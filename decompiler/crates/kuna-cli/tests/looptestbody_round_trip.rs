//! (kuna `looptest`) Guarded loops whose bound the body reloads after a call
//! and whose reloaded value is used after the loop, so the guard and the latch
//! test one variable.  The gcc -O2 image is printed under `proven` and
//! `carried`; the loop lines each value prints must appear, and the printed C is
//! compiled beside the fixture source (functions renamed `s_<name>`) under gcc
//! and clang at -O0 and -O2: on every list length from zero up, with the key
//! present and absent, each printed function must return what the source
//! returns and leave the same list.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/looptestbody.c");

const FUNCS: &[&str] = &["append_unique", "index_of"];

const PRELUDE: &str = "#include <stdio.h>\n#include <string.h>\n#define LOOPTESTBODY_NO_MAIN\n\
typedef struct { int field_0x0; long field_0x8; } struct_0;\n\
typedef struct { int field_0x0; long field_0x8; } struct_1;\n";

/// Runs each printed function and its source twin on copies of the same list
/// and compares the result and the list each leaves.
const MAIN: &str = r#"
#define F(ret, f) ((ret (*)())(void (*)())f)
static int bad;
int main(void) {
  for (int n = 0; n <= 4; n++) {
    for (long x = 0; x <= 5; x++) {
      long gv[8] = {2, 4, 1, 3}, wv[8] = {2, 4, 1, 3};
      struct list g = {n, gv}, w = {n, wv};
      int got = F(int, append_unique)(&g, x), want = s_append_unique(&w, x);
      if (got != want || g.n != w.n || memcmp(gv, wv, sizeof gv)) {
        printf("append_unique(n=%d, x=%ld): %d n=%d, want %d n=%d\n", n, x, got, g.n, want, w.n);
        bad++;
      }
      got = F(int, index_of)(&g, x);
      want = s_index_of(&w, x);
      if (got != want) {
        printf("index_of(n=%d, x=%ld): %d, want %d\n", g.n, x, got, want);
        bad++;
      }
    }
  }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["proven"], "append_unique", "\n  while ((int)v3 < v1) {"),
    (&["carried"], "append_unique", "\n  if (1 <= v1) {"),
    (&["proven", "carried"], "append_unique", "    v1 = a0->field_0x0;"),
    (&["proven"], "index_of", "\n  while ((int)v3 < (int)v2) {"),
    (&["carried"], "index_of", "\n  if (1 <= (int)v2) {"),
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
fn guard_tested_body_variables_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("looptestbody_gcc_O2_x86_64");
    for value in ["carried", "proven"] {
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
                let src = common::scratch_file(&format!("looptestbody-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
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
                    "the image printed with looptest {value} and built by {cc} {level} returns another value or \
                     leaves another list:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
