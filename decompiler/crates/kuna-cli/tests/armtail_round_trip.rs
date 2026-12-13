//! (kuna `armtail`) A nested block's last constant guard, printed wrapped.
//! The image is printed with `armtail off` and with the default, `check`
//! must print the form each value gives and `reset` and `pick` the same
//! either way, and the printed C is compiled beside the fixture source
//! (functions renamed `s_<name>`) under gcc and clang at -O0 and -O2: every
//! printed function must return what the source returns, call `note` and
//! `work` as often, write the same text and leave `dirty` as the source does.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/armtail.c");

const FUNCS: &[&str] = &["check", "reset", "pick"];

const PRELUDE: &str = "#define _GNU_SOURCE\n#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n#define ARMTAIL_NO_MAIN\n";

/// Calls each printed function and its source twin from the same state and
/// compares what each returns, how often it calls the helpers, what it
/// writes and what it leaves in `dirty`.
const MAIN: &str = r#"
#define F(ret, f) ((ret (*)())(void (*)())f)
static int bad;
static void same(const char *what, int i, long long got, long long want) {
  if (got != want) { printf("%s [%d]: %llx, want %llx\n", what, i, got, want); bad++; }
}
/* Runs one call with stdout captured; returns its value, sets *text. */
#define RUN(expr, text, len) ({ FILE *old = stdout; stdout = open_memstream(&text, &len); \
  long long r_ = (expr); fclose(stdout); stdout = old; r_; })
int main(void) {
  int i = 0;
  for (int n = -3; n < 6; n++) {
    for (int m = 0; m < 6; m++) {
      for (int st = 0; st < 4; st++, i++) {
        char *t1 = 0, *t2 = 0;
        size_t n1 = 0, n2 = 0;
        verbose = st & 1;
        dirty = st >> 1;
        int c0 = calls;
        long long got = RUN(F(int, check)(n, m), t1, n1);
        int c1 = calls, d1 = dirty;
        dirty = st >> 1;
        long long want = RUN(s_check(n, m), t2, n2);
        same("check", i, got, want);
        same("check calls", i, c1 - c0, calls - c1);
        same("check text", i, n1 == n2 && memcmp(t1, t2, n1) == 0, 1);
        same("check dirty", i, d1, dirty);
        free(t1);
        free(t2);
        dirty = st >> 1;
        c0 = calls;
        got = RUN(F(int, pick)(n, m), t1, n1);
        c1 = calls;
        want = RUN(s_pick(n, m), t2, n2);
        same("pick", i, got, want);
        same("pick calls", i, c1 - c0, calls - c1);
        same("pick text", i, n1 == n2 && memcmp(t1, t2, n1) == 0, 1);
        free(t1);
        free(t2);
        dirty = st >> 1;
        c0 = calls;
        RUN((F(void, reset)(n), 0), t1, n1);
        c1 = calls;
        d1 = dirty;
        dirty = st >> 1;
        RUN((s_reset(n), 0), t2, n2);
        same("reset calls", i, c1 - c0, calls - c1);
        same("reset text", i, n1 == n2 && memcmp(t1, t2, n1) == 0, 1);
        same("reset dirty", i, d1, dirty);
        free(t1);
        free(t2);
      }
    }
  }
  return bad != 0;
}
"#;

/// check's nested block as printed with `off` and with the default.
const CHECK: (&str, &str) = (
    "    if (a1 == 3)\n      return -1;\n    note(\"negative\\n\");\n    work(a1);\n    return -1;",
    "    if (a1 != 3) {\n      note(\"negative\\n\");\n      work(a1);\n    }\n    return -1;",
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
fn nested_constant_guards_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("armtail_gcc_O2_x86_64");
    let mut printed = Vec::new();
    for opt in ["off", "on"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "armtail", opt];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "armtail {opt}: {err}");
        let body = function(&text, "check");
        let (want, not) = if opt == "on" { (CHECK.1, CHECK.0) } else { (CHECK.0, CHECK.1) };
        assert!(body.contains(want) && !body.contains(not), "check armtail {opt}:\n{body}");
        printed.push([function(&text, "reset").to_string(), function(&text, "pick").to_string()]);
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("armtail-{opt}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (armtail {opt}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with armtail {opt} and built by {cc} {level} computes a different value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
    assert_eq!(printed[0], printed[1], "reset and pick must print the same with either value");
}
