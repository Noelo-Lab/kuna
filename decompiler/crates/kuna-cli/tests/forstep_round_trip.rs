//! (kuna `forstep`) A top-tested loop's step prints as the `for` update. Each
//! fixture's gcc -O2 image is printed under every value; the loop lines each
//! value prints must appear, and the printed C is compiled beside the fixture
//! source (functions renamed `s_<name>`) under gcc and clang at -O0 and -O2: on
//! every input each printed function must return what the source returns and
//! make the same calls in the same order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

/// One fixture: its source, image, functions, round-trip driver and the loop
/// lines each value prints.
struct Fixture {
    source: &'static str,
    image: &'static str,
    funcs: &'static [&'static str],
    main: &'static str,
    spelled: &'static [(&'static [&'static str], &'static str, &'static str)],
}

const FIXTURES: &[Fixture] = &[
    Fixture {
        source: include_str!("../../kuna-analysis/tests/fixtures/forstep.c"),
        image: "forstep_gcc_O2_x86_64",
        funcs: &["setbits", "backspace", "sumptr", "readsnew", "stepexit", "grid"],
        main: MAIN,
        spelled: SPELLED,
    },
    Fixture {
        source: include_str!("../../kuna-analysis/tests/fixtures/forstepread.c"),
        image: "forstepread_gcc_O2_x86_64",
        funcs: &["scanpre", "callnew", "skipto", "findch", "findidx", "breakread", "nestread"],
        main: MAIN_READ,
        spelled: SPELLED_READ,
    },
];

const PRELUDE: &str = "#include <stdbool.h>\n#include <string.h>\n#define FORSTEP_NO_MAIN\n";

/// Runs each printed function and its source twin on equal inputs and compares
/// the result and the call log.
const MAIN: &str = r#"
static int bad;
static long got[64];
static int ngot;
static void start(void) { norder = 0; memset(order, 0, sizeof order); }
static void keep(void) { ngot = norder; memcpy(got, order, sizeof order); }
static void same(const char *what, int arg, long g, long w) {
  if (g != w || ngot != norder || memcmp(got, order, ngot * sizeof(long))) {
    printf("%s(%d): %ld after %d calls, want %ld after %d\n", what, arg, g, ngot, w, norder);
    bad++;
  }
}
#define RUN(name, arg, ...) do { \
    start(); long g = (long)name(__VA_ARGS__); keep(); \
    start(); long w = (long)s_##name(__VA_ARGS__); \
    same(#name, arg, g, w); \
  } while (0)
int main(void) {
  static const unsigned short M[] = {0, 1, 0x8000, 0x8421, 0xffff, 0x1234};
  for (int k = 0; k < 6; k++)
    RUN(setbits, k, 0x12345678u + k, (unsigned)k, M[k]);
  int a[6] = {3, -1, 4, 0, 5, -9};
  for (int n = -1; n <= 6; n++) {
    int b1[8] = {0}, b2[8] = {0};
    RUN(backspace, n, n);
    RUN(sumptr, n, a, a + (n < 0 ? 0 : n));
    start(); long g = readsnew(b1, n); keep(); start(); long w = s_readsnew(b2, n);
    same("readsnew", n, g, w);
    if (memcmp(b1, b2, sizeof b1)) { printf("readsnew(%d): array differs\n", n); bad++; }
    RUN(stepexit, n, n);
    for (int m = 0; m <= 3; m++)
      RUN(grid, n * 10 + m, n, m);
  }
  return bad != 0;
}
"#;

/// Runs forstepread.c's functions and their source twins.
const MAIN_READ: &str = r#"
static int bad;
static long got[64];
static int ngot;
static void start(void) { norder = 0; memset(order, 0, sizeof order); }
static void keep(void) { ngot = norder; memcpy(got, order, sizeof order); }
static void same(const char *what, int arg, long g, long w) {
  if (g != w || ngot != norder || memcmp(got, order, ngot * sizeof(long))) {
    printf("%s(%d): %ld after %d calls, want %ld after %d\n", what, arg, g, ngot, w, norder);
    bad++;
  }
}
#define RUN(name, arg, ...) do { \
    start(); long g = (long)name(__VA_ARGS__); keep(); \
    start(); long w = (long)s_##name(__VA_ARGS__); \
    same(#name, arg, g, w); \
  } while (0)
int main(void) {
  static const char text[] = "banana bandana";
  int a[7] = {3, -1, 4, 0, 5, -9, 4};
  for (int n = -1; n <= 7; n++) {
    int len = n < 0 ? 0 : n;
    RUN(scanpre, n, text, text + len);
    RUN(callnew, n, n * 2);
    start(); long g = (long)((const char *)skipto(text, text + len, 'n') - text); keep();
    start(); long w = (long)(s_skipto(text, text + len, 'n') - text);
    same("skipto", n, g, w);
    RUN(findch, n, text, n, 'n');
    RUN(findch, n, text, n, 'z');
    RUN(findidx, n, a, n, 4);
    RUN(findidx, n, a, n, 0);
    RUN(breakread, n, a, n);
    for (int m = -1; m <= 3; m++)
      RUN(nestread, n * 10 + m, n, m);
  }
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["on"], "setbits", "  for (v2 = 0; v2 != 0x10; v2 = v2 + 1) {"),
    (&["wide", "mid", "off"], "setbits", "  while (v2 != 0x10) {"),
    (&["on", "wide", "mid"], "backspace", "  for (v1 = 0; a0 > v1; v1 = v1 + 1) {"),
    (&["off"], "backspace", "    v1 += 1;"),
    (&["on", "wide", "mid"], "sumptr", "  for (; a1 != a0; a0 = &a0[1]) {"),
    (&["off"], "sumptr", "    a0 = &a0[1];"),
    // A return of the stepped value after the step prints the step's expression.
    (&["on", "wide"], "stepexit", "  for (v1 = 0; a0 > v1; v1 = v1 + 1) { // branch-flip"),
    (&["on", "wide"], "stepexit", "      return v1 + 1;"),
    (&["mid", "off"], "stepexit", "  while (a0 > v1) {"),
    (&["on"], "grid", "  for (v3 = 0; v3 < a0; v3 = v3 + 1) {"),
    (&["wide", "mid", "off"], "grid", "  while (v3 < a0) {"),
    // The inner step goes through a temporary copied back at the latch.
    (&["on", "wide"], "grid", "    for (; a1 > v1; v1 = v1 + 1) {"),
    (&["mid", "off"], "grid", "    while (a1 > v1) {"),
];

/// The values that print each line of a forstepread.c function.
const SPELLED_READ: &[(&[&str], &str, &str)] = &[
    // The body reads the stepped pointer: `*p` prints `p[1]`.
    (&["on", "wide"], "scanpre", "  for (; a1 != a0; a0 = &a0[1]) {"),
    (&["on", "wide"], "scanpre", "    v1 += (unsigned long)(a0[1] == 'a');"),
    (&["mid", "off"], "scanpre", "  while (a1 != a0) {"),
    // A temporary step, with an early return that never reads the counter.
    (&["on", "wide"], "findch", "  for (v2 = 0; v2 < a1; v2 = v2 + 1) {"),
    (&["mid", "off"], "findch", "    v1 = v2 + 1;"),
    // The step goes through a pointer cast: it stays in the body.
    (&["on", "wide", "mid", "off"], "skipto", "  while (a0 != a1) {"),
];

/// The printed function `name`, from its header comment to the next.
fn function<'a>(text: &'a str, name: &str) -> &'a str {
    let start = text.find(&format!("// Function: {name} @")).unwrap_or_else(|| panic!("no {name}:\n{text}"));
    let rest = &text[start + 1..];
    &text[start..start + 1 + rest.find("// Function:").unwrap_or(rest.len())]
}

/// The source with every fixture function renamed `s_<name>`.
fn reference(fx: &Fixture) -> String {
    let mut src = fx.source.to_string();
    for name in fx.funcs {
        src = src.replace(&format!(" {name}("), &format!(" s_{name}(")).replace(&format!("*{name}("), &format!("*s_{name}("));
    }
    src
}

#[test]
fn for_steps_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    for fx in FIXTURES {
        let reference = reference(fx);
        let funcs = fx.funcs.join(",");
        let path = common::fixture(fx.image);
        for value in ["off", "mid", "wide", "on"] {
            let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "forstep", value];
            let (text, err, rc) = common::run_kuna(&args);
            assert_eq!(rc, 0, "forstep {value}: {err}");
            for &(values, name, line) in fx.spelled {
                let body = function(&text, name);
                assert_eq!(body.contains(line), values.contains(&value), "{name} forstep {value}, {line:?}:\n{body}");
            }
            let program = format!("{PRELUDE}{reference}\n{text}\n{}", fx.main);
            for cc in &compilers {
                for level in ["-O0", "-O2"] {
                    let src = common::scratch_file(&format!("{}-{value}-{cc}{level}", fx.image), "c");
                    let exe = src.with_extension("exe");
                    std::fs::write(&src, &program).unwrap();
                    let out = Command::new(cc)
                        .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                        .args(common::CC_GCC15_DEMOTE)
                        .capped_output()
                        .expect("spawn the C compiler");
                    assert!(
                        out.status.success(),
                        "{cc} {level} rejected the printed C (forstep {value}):\n{}\n{text}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                    let run = Command::new(&exe).capped_output().expect("run the round trip");
                    assert!(
                        run.status.success(),
                        "the image printed with forstep {value} and built by {cc} {level} computes a different \
                         value or makes its calls in another order:\n{}\n{text}",
                        String::from_utf8_lossy(&run.stdout)
                    );
                }
            }
        }
    }
}
