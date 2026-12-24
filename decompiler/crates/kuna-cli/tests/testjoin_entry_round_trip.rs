//! (kuna `testjoin entry`) A loop gcc enters at its test from two places gets one
//! entry. The gcc -O2 image is printed under `on` and `entry`; the loop lines each
//! value prints must appear, and the printed C is compiled beside the fixture
//! source (functions renamed `s_<name>`) under gcc and clang at -O0 and -O2: on
//! every input each printed function must leave the same buffer, or free the same
//! nodes in the same order and leave the same lists.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/loopentry.c");

const FUNCS: &[&str] = &["attach", "free_lists"];

/// `free` only logs its argument, so both twins can run on one set of nodes.
const PRELUDE: &str = r#"#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define LOOPENTRY_NO_MAIN
static void *freed[64];
static int nfreed;
static void logfree(void *p) { if (nfreed < 64) freed[nfreed++] = p; }
#define free logfree
"#;

/// Runs each printed function and its source twin on the same inputs.
const MAIN: &str = r#"
static int bad;
static struct lists *build(struct lists *l, struct node *n, int shape) {
  memset(l, 0, sizeof *l);
  struct node **head[3] = {&l->a, &l->b, &l->c};
  int k = 0;
  for (int h = 0; h < 3; h++, shape /= 4)
    for (int i = 0; i < shape % 4; i++, k++) { n[k].next = *head[h]; n[k].id = k; *head[h] = &n[k]; }
  return l;
}
int main(void) {
  static const char *D[] = {".", "", "a", "a/", "..", "./", "/", "dir"};
  static const char *N[] = {"", "x", "yz"};
  for (unsigned i = 0; i < sizeof D / sizeof D[0]; i++)
    for (unsigned k = 0; k < sizeof N / sizeof N[0]; k++) {
      char g[32], w[32];
      memset(g, 'Q', sizeof g); memset(w, 'Q', sizeof w);
      attach(g, (char *)D[i], (char *)N[k]);
      s_attach(w, D[i], N[k]);
      if (memcmp(g, w, sizeof g)) { printf("attach(\"%s\", \"%s\"): %s, want %s\n", D[i], N[k], g, w); bad++; }
    }
  static struct lists lg, lw;
  struct node n[9];
  for (int shape = 0; shape < 64; shape++) {
    void *log[64];
    int nlog;
    nfreed = 0; free_lists(build(&lg, n, shape)); nlog = nfreed; memcpy(log, freed, sizeof log);
    nfreed = 0; s_free_lists(build(&lw, n, shape));
    if (nlog != nfreed || memcmp(log, freed, nlog * sizeof(void *)) || memcmp(&lg, &lw, sizeof lg)) {
      printf("free_lists(%d): %d frees, want %d\n", shape, nlog, nfreed);
      bad++;
    }
  }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["entry"], "attach", "  for (; *a2; a2 = &a2[1]) {"),
    (&["on"], "attach", "  for (; v1 = *a2, v1; a2 = &a2[1]) {"),
    (&["entry"], "free_lists", "  while (ptr = ((unsigned long **)a0)[0x200], ptr) {"),
    (&["entry"], "free_lists", "  while (ptr_2 = ((unsigned long **)a0)[0x201], ptr_2) {"),
    (&["on"], "free_lists", "  if (!ptr) goto label_"),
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
fn loops_entered_at_their_test_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("loopentry_gcc_O2_x86_64");
    for value in ["on", "entry"] {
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
                let src = common::scratch_file(&format!("testjoin-entry-{value}-{cc}{level}"), "c");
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
                    "the image printed with testjoin {value} and built by {cc} {level} leaves a different buffer \
                     or frees other nodes:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
