//! (kuna `errtail`) Guard clauses whose shared error tail gcc cross-jumped,
//! split back into one tail per guard.  The image is printed with `errtail
//! off` and with the default, `commit` must print the form each value gives,
//! and the printed C is compiled beside the fixture source (functions renamed
//! `s_<name>`) under gcc and clang at -O0 and -O2: every printed function must
//! return what the source returns, call `step` as often, free as many buffers
//! and write the same text.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/errtail.c");

const FUNCS: &[&str] = &["commit", "report", "both"];

/// Counts the buffers each function frees; the source's own
/// `#include <stdlib.h>` is then a no-op.
const PRELUDE: &str = "#define _GNU_SOURCE\n#include <stdio.h>\n#include <stdlib.h>\n#define ERRTAIL_NO_MAIN\n\
static int frees;\nstatic void counted_free(void *p) { frees++; free(p); }\n#define free counted_free\n";

/// Calls each printed function and its source twin with the same inputs and
/// compares what each returns, how often it calls `step`, how many buffers it
/// frees and what it writes.
const MAIN: &str = r#"
#define F(ret, f) ((ret (*)())(void (*)())f)
static int bad;
static void check(const char *what, int i, long long got, long long want) {
  if (got != want) { printf("%s [%d]: %llx, want %llx\n", what, i, got, want); bad++; }
}
int main(void) {
  int i = 0;
  for (char x = 'v'; x <= '~'; x++) {
    for (char y = 'v'; y <= '~'; y++) {
      for (int extra = 0; extra < 2; extra++, i++) {
        char a[2] = { x, 0 }, b[2] = { y, 0 };
        int c0 = calls, f0 = frees;
        int got = F(int, commit)(a, b, extra);
        int c1 = calls, f1 = frees;
        int want = s_commit(a, b, extra);
        check("commit", i, got, want);
        check("commit steps", i, c1 - c0, calls - c1);
        check("commit frees", i, f1 - f0, frees - f1);
      }
    }
    char buf[3] = { x, '\n', 0 };
    for (int mode = 0; mode < 2; mode++, i++) {
      char *t1 = 0, *t2 = 0;
      size_t n1 = 0, n2 = 0;
      FILE *m1 = open_memstream(&t1, &n1), *m2 = open_memstream(&t2, &n2);
      int c0 = calls;
      F(void, report)(m1, mode, buf);
      int c1 = calls;
      s_report(m2, mode, buf);
      fclose(m1);
      fclose(m2);
      check("report steps", i, c1 - c0, calls - c1);
      check("report text", i, n1 == n2 && memcmp(t1, t2, n1) == 0, 1);
      free(t1);
      free(t2);
    }
    char a[2] = { x, 0 };
    int c0 = calls, f0 = frees;
    int got = F(int, both)(a);
    int c1 = calls, f1 = frees;
    check("both", i, got, s_both(a));
    check("both steps", i, c1 - c0, calls - c1);
    check("both frees", i, f1 - f0, frees - f1);
  }
  return bad != 0;
}
"#;

/// commit's second guard as printed with `off` and with the default.
const COMMIT: (&str, &str) = (
    "  if (step(ptr,2)) {\n    free(ptr);\n    if (a2) {",
    "  if (!step(ptr,2)) {\n    free(ptr);\n    return 0;\n  }\n  free(ptr);\n  if (a2) {",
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
fn split_error_tails_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("errtail_gcc_O2_x86_64");
    let mut printed = Vec::new();
    for opt in ["off", "on"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "errtail", opt];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "errtail {opt}: {err}");
        let body = function(&text, "commit");
        let (want, not) = if opt == "on" { (COMMIT.1, COMMIT.0) } else { (COMMIT.0, COMMIT.1) };
        assert!(body.contains(want) && !body.contains(not), "commit errtail {opt}:\n{body}");
        printed.push([function(&text, "report").to_string(), function(&text, "both").to_string()]);
        let program = format!("{PRELUDE}#include <string.h>\n{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("errtail-{opt}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (errtail {opt}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with errtail {opt} and built by {cc} {level} computes a different value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
    // An if/else join and a `||` guard keep their shared tail.
    assert_eq!(printed[0], printed[1], "report and both must print the same with either value");
}
