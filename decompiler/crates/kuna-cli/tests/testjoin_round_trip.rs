//! (kuna `testjoin`) Two copies of a conditional test the compiler duplicated
//! join into one. The gcc -O2 image is printed under both values; the loop lines
//! each value prints must appear, and the printed C is compiled beside the
//! fixture source (functions renamed `s_<name>`) under gcc and clang at -O0 and
//! -O2: on every input each printed function must return what the source
//! returns and leave the same count.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/testjoin.c");

const FUNCS: &[&str] = &["skip_space", "count_blanks", "lead_ws", "count_words"];

const PRELUDE: &str = "#include <stdbool.h>\n#define TESTJOIN_NO_MAIN\n";

/// Runs each printed function and its source twin on the same strings.
const MAIN: &str = r#"
static int bad;
static const char *const IN[] = {
  "", " ", "\t", "x", " x", "\tx", " \t \tx y", "\t\t  ", "\n\n x", " \n\t\n", "a b\tc  d ", "  ab\t\tcd\n",
};
int main(void) {
  for (unsigned i = 0; i < sizeof IN / sizeof IN[0]; i++) {
    const char *s = IN[i];
    int n1 = -1, n2 = -1;
    if ((const char *)skip_space((char *)s) != s_skip_space(s)) { printf("skip_space(%u)\n", i); bad++; }
    if (count_blanks((char *)s, &n1) != s_count_blanks(s, &n2) || n1 != n2) { printf("count_blanks(%u)\n", i); bad++; }
    if (lead_ws((char *)s) != s_lead_ws(s)) { printf("lead_ws(%u)\n", i); bad++; }
    if (count_words((char *)s) != s_count_words(s)) { printf("count_words(%u)\n", i); bad++; }
  }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["on"], "skip_space", "  while ((v2 == ' ' || (v2 == '\\t'))) {"),
    (&["off"], "skip_space", "  if (v1 != ' ') goto label_"),
    (&["on"], "lead_ws", "  while ((v2 == ' ' || (v2 == '\\t'))) {"),
    (&["off"], "lead_ws", "  if (v1 != ' ') goto label_"),
    (&["on", "off"], "count_blanks", "  if (2 <= (unsigned char)(v1 - 9U)) goto label_"),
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
        src = src.replace(&format!(" {name}("), &format!(" s_{name}(")).replace(&format!("*{name}("), &format!("*s_{name}("));
    }
    src
}

#[test]
fn joined_tests_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("testjoin_gcc_O2_x86_64");
    for value in ["off", "on"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "testjoin", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "testjoin {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} testjoin {value}, {line:?}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("testjoin-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (testjoin {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with testjoin {value} and built by {cc} {level} computes a different value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
