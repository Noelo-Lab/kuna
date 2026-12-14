//! (kuna `headsink`) A loop's first statement, which the compiler computes in
//! front of the loop and again after the exit test, runs once at the loop top.
//! The gcc -O2 image is printed under both values; the loop lines each value
//! prints must appear, and the printed C is compiled beside the fixture source
//! under gcc and clang at -O0 and -O2: on every input each printed function must
//! return what its source twin returns and make the same calls in the same order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/headsink.c");

const FUNCS: &[&str] = &["install", "findpid", "sumarr", "clobber"];

const PRELUDE: &str = "#include <stdbool.h>\n#include <string.h>\n#define HEADSINK_NO_MAIN\n";

/// Runs each printed function and its twin on equal inputs: install against
/// the source's (renamed s_install), the assembly functions against their C
/// twins. clobber's store may hit the element it loaded first.
const MAIN: &str = r#"
static int bad;
static void check(const char *what, int arg, long got, long want) {
  if (got != want) { printf("%s(%d): %ld, want %ld\n", what, arg, got, want); bad++; }
}
int main(void) {
  long log[64]; int n;
  norder = 0; install(); n = norder; memcpy(log, order, sizeof log);
  norder = 0; s_install();
  check("install", 0, n == norder && !memcmp(log, order, n * sizeof(long)), 1);
  for (int len = 1; len <= 4; len++) {
    struct proc ps[4];
    for (int i = 0; i < len; i++) { ps[i].next = &ps[(i + 1) % len]; ps[i].pid = 10 + i; }
    for (int pid = 9; pid <= 14; pid++)
      check("findpid", pid, findpid(ps, pid), findpid_c(ps, pid));
    int a[4] = {3, -1, 7, 2}, b[4] = {3, -1, 7, 2};
    check("sumarr", len, sumarr(a, a + len), sumarr_c(a, a + len));
    for (int at = 0; at < len; at++) {
      memcpy(a, b, sizeof a);
      long got = clobber(a, a + len, a + at);
      memcpy(a, b, sizeof a);
      check("clobber", at, got, clobber_c(a, a + len, a + at));
    }
  }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["off"], "install", "  v2 = 2;"),
    (&["on"], "install", "    v1 = *(char *)v2;"),
    (&["off"], "sumarr", "  while( true ) {"),
    (&["on"], "sumarr", "  do {"),
    (&["off"], "findpid", "  while (v3 != a1) {"),
    (&["on"], "findpid", "    v1 = *(int *)&v3[1];"),
    (&["on", "off"], "clobber", "    v2 = *a0;"),
];

/// The printed function `name`, from its header comment to the next.
fn function<'a>(text: &'a str, name: &str) -> &'a str {
    let start = text.find(&format!("// Function: {name} @")).unwrap_or_else(|| panic!("no {name}:\n{text}"));
    let rest = &text[start + 1..];
    &text[start..start + 1 + rest.find("// Function:").unwrap_or(rest.len())]
}

#[test]
fn loop_top_statements_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = SOURCE.replace("void install(void)", "void s_install(void)");
    let funcs = FUNCS.join(",");
    let path = common::fixture("headsink_gcc_O2_x86_64");
    for value in ["off", "on"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "headsink", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "headsink {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} headsink {value}, {line:?}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("headsink-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (headsink {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with headsink {value} and built by {cc} {level} computes a different \
                     value or makes its calls in another order:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
