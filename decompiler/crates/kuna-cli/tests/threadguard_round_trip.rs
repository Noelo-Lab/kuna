//! (kuna `threadguard`) List walks whose guard gcc threaded past the test
//! after the loop. The gcc -O2 image is printed with the option on and off;
//! the lines each value prints must appear, and the printed C is compiled
//! beside the fixture source (functions renamed `s_<name>`) under gcc and clang
//! at -O0 and -O2: on lists of every length from 0 to 12 (and lists of zeros
//! and of positive values), each printed function must return what the source
//! returns and log the same `fail` calls.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/threadguard.c");

const FUNCS: &[&str] = &["list_sum", "list_neg", "list_len", "list_max", "list_find"];

const PRELUDE: &str = "#define THREADGUARD_NO_MAIN\n";

/// Runs each printed function and its source twin on the same lists and
/// compares the results and the `fail` log each leaves.
const MAIN: &str = r#"
static int bad;
#define SAME(name, n, ...) do { \
    nseen = 0; int g = name(__VA_ARGS__); int ng = nseen; const char *sg = ng ? seen[0] : 0; \
    nseen = 0; int w = s_##name(__VA_ARGS__); \
    if (g != w || ng != nseen || (ng && sg != seen[0])) { \
      printf("%s(%d): %d and %d fail calls, want %d and %d\n", #name, n, g, ng, w, nseen); \
      bad++; \
    } \
  } while (0)
static struct node ns[12];
static struct node *list(const int *v, int len) {
  for (int i = 0; i < len; i++) {
    ns[i].v = v[i];
    ns[i].next = i + 1 < len ? &ns[i + 1] : 0;
  }
  return len ? &ns[0] : 0;
}
int main(void) {
  static const int mixed[12] = {3, -1, 0, 7, -5, 2, 9, -8, 4, 1, 6, -2};
  static const int zeros[12];
  static const int pos[12] = {1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12};
  const int *sets[3] = {mixed, zeros, pos};
  for (int k = 0; k < 3; k++) {
    for (int len = 0; len <= 12; len++) {
      struct node *p = list(sets[k], len);
      SAME(list_sum, len, (void *)p);
      SAME(list_neg, len, (void *)p);
      SAME(list_len, len, (void *)p);
      SAME(list_max, len, (void *)p);
      SAME(list_find, len, (void *)p, 4);
      SAME(list_find, len, (void *)p, 100);
    }
  }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["on"], "list_sum", "  v1 = 0;\n  while (a0) {"),
    (&["off"], "list_sum", "  if (a0) {"),
    (&["on"], "list_neg", "  v2 = 0;\n  while (a0) {"),
    (&["on"], "list_neg", "  if (v2)\n    return v2;"),
    (&["on"], "list_len", "  for (; a0; a0 = (unsigned long *)*a0) {"),
    (&["off"], "list_len", "  if (!a0)\n    return 0;"),
    (&["on"], "list_max", "  v2 = -1;\n  while (a0) {"),
    (&["on"], "list_find", "  v1 = 0;\n  while (a0) {"),
    (&["off"], "list_find", "  if (!a0)\n    return -1;"),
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
        src = src.replace(&format!("*{name}("), &format!("*s_{name}("));
    }
    src
}

#[test]
fn threaded_guards_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("threadguard_gcc_O2_x86_64");
    for value in ["off", "on"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "threadguard", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "threadguard {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} threadguard {value}, {line:?}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("threadguard-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (threadguard {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with threadguard {value} and built by {cc} {level} returns other values or \
                     makes other fail calls:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
