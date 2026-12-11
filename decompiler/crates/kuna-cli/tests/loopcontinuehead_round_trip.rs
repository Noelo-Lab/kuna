//! (kuna `loopcontinue auto`) Tests into a `while` loop's test, which gcc -O0
//! lays out after the body, keep the `continue;` statements the source wrote
//! apart. The gcc -O0 image is printed under `auto` and `autolatch`; the
//! lines each value prints must appear, and the printed C is compiled beside
//! the fixture source (functions renamed `s_<name>`) under gcc and clang at
//! -O0 and -O2: on every input each printed function must return what the
//! source returns and make the same calls in the same order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/loopcontinuehead.c");

const FUNCS: &[&str] = &["words", "fields"];

const PRELUDE: &str = "#include <string.h>\n#define LOOPCONTINUEHEAD_NO_MAIN\n";

/// Runs each printed function and its source twin on the same feed and
/// compares the result, the call log and where the feed stopped.
const MAIN: &str = r#"
static int bad;
struct run { int ret; int log[64]; int n; const char *feed; };
static void take(struct run *r, int ret) {
  r->ret = ret; r->n = norder; memcpy(r->log, order, sizeof order); r->feed = feed;
}
#define RUN(name, in, k) do { \
    struct run g, w; \
    feed = in; norder = 0; take(&g, name(k)); \
    feed = in; norder = 0; take(&w, s_##name(k)); \
    if (g.ret != w.ret || g.n != w.n || memcmp(g.log, w.log, g.n * sizeof(int)) || g.feed != w.feed) { \
      printf("%s(\"%s\"): %d after %d calls, want %d after %d\n", #name, in, g.ret, g.n, w.ret, w.n); \
      bad++; \
    } \
  } while (0)
int main(void) {
  static const char *F[] = {"", "a", " ", "\t", ":", "a b:\tc;d", "a b:c.d", ".", " .x", ";;a", "abc def"};
  for (unsigned i = 0; i < sizeof F / sizeof F[0]; i++) {
    RUN(words, F[i], 1);
    RUN(fields, F[i], 2);
  }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["auto"], "words", "    if ((v2 == 0x20) || (v2 == 9)) continue;"),
    (&["auto"], "words", "    if (stop(v2)) continue;"),
    (&["autolatch"], "words", "    if (((v2 == 0x20) || (v2 == 9)) || (stop(v2))) continue;"),
    (&["auto", "autolatch"], "fields", "    if (v1 == 0x2e) break;"),
    (&["auto"], "fields", "    if (v1 == 0x20) continue;"),
    (&["auto"], "fields", "    if (stop(v1)) continue;"),
    (&["autolatch"], "fields", "    if ((v1 == 0x20) || (stop(v1))) continue;"),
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
fn loop_head_continues_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("loopcontinuehead_gcc_O0_x86_64");
    for value in ["auto", "autolatch"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "loopcontinue", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "loopcontinue {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} loopcontinue {value}, {line:?}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("loopcontinuehead-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (loopcontinue {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with loopcontinue {value} and built by {cc} {level} computes a different \
                     value or makes its calls in another order:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
