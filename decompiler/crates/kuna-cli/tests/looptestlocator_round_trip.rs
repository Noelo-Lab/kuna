//! (kuna `looptest`) Guarded loops with a C library locator call
//! (`__ctype_b_loc`, `__ctype_tolower_loc`) between the guard and the loop.
//! The gcc -O2 image is printed under `proven` and `binary`; the loop lines
//! each value prints must appear, and the printed C is compiled beside the
//! fixture source (functions renamed `s_<name>`) under gcc and clang at -O0
//! and -O2: on every input, including zero and negative counts and empty
//! strings, each printed function must return what the source returns and
//! leave the same buffer.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/looptestlocator.c");

const FUNCS: &[&str] = &["count_alpha", "clear_upper", "lower"];

const PRELUDE: &str = "#include <string.h>\n#define LOOPTESTLOCATOR_NO_MAIN\n";

/// Runs each printed function and its source twin on copies of the same
/// string and compares the result and the buffer each leaves.
const MAIN: &str = r#"
static int bad;
static void same(const char *what, const char *in, long n, long g, long w, const char *gb, const char *wb) {
  if (g != w || memcmp(gb, wb, 16)) {
    printf("%s(\"%s\", %ld): %ld \"%s\", want %ld \"%s\"\n", what, in, n, g, gb, w, wb);
    bad++;
  }
}
int main(void) {
  static const char *S[] = {"", "a", "Ab C9z", "UPPER lower", "\xc9t\xe9", "12345678901"};
  for (unsigned i = 0; i < sizeof S / sizeof S[0]; i++) {
    char g[16], w[16];
    long len = (long)strlen(S[i]);
    for (long n = -2; n <= len; n++) {
      memset(g, 0, 16); memset(w, 0, 16); strcpy(g, S[i]); strcpy(w, S[i]);
      same("count_alpha", S[i], n, count_alpha((void *)g, n), s_count_alpha((void *)w, n), g, w);
      lower((void *)g, n); s_lower(w, n);
      same("lower", S[i], n, 0, 0, g, w);
    }
    memset(g, 0, 16); memset(w, 0, 16); strcpy(g, S[i]); strcpy(w, S[i]);
    clear_upper((void *)g); s_clear_upper((void *)w);
    same("clear_upper", S[i], 0, 0, 0, g, w);
  }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["proven"], "count_alpha", "\n  v2 = __ctype_b_loc();"),
    (&["proven"], "count_alpha", "  while (v1 > a0) {"),
    (&["binary"], "count_alpha", "  if (1 <= a1) {"),
    (&["proven"], "clear_upper", "  while (v1) {"),
    (&["binary"], "clear_upper", "    } while (v1);"),
    (&["proven"], "lower", "\n  v1 = __ctype_tolower_loc();"),
    (&["binary"], "lower", "    v1 = __ctype_tolower_loc();"),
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
fn locator_calls_before_a_loop_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("looptestlocator_gcc_O2_x86_64");
    for value in ["binary", "proven"] {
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
                let src = common::scratch_file(&format!("looptestlocator-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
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
                    "the image printed with looptest {value} and built by {cc} {level} returns another count or \
                     leaves another buffer:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
