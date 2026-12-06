//! An argument register gcc -O2 loads once and keeps across a call to a local
//! function that never writes it reaches the later call that reads it. The
//! gcc -O2 image of `argkeep.c` is printed with default options, and each
//! printed `k_*` caller is compiled beside the fixture source (its own callers
//! renamed `s_<name>`) under gcc and clang at -O0 and -O2: every printed caller
//! must return what the source returns and leave the globals as the source
//! does. The callers keep one, two or three arguments across a leaf that
//! writes memory directly (`note`), one that stores (`scrub`), one that writes
//! no memory (`tally`), one that calls another function (`note_twice`), and
//! before a reader too long to read whole (`drop`); `k_own` keeps its own
//! incoming register. The control is a callee that writes the register through
//! the function it calls (`spoil`). A caller printed with an argument lost, or
//! with one given to the wrong call, computes another value. `k_var`, whose
//! variadic reader only stores what it takes, is the stage test's.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/argkeep.c");

const CALLEES: &[&str] = &[
    "note", "tally", "note_twice", "scrub", "take1", "take2", "take3", "pick", "spoil", "big", "drop", "vsum",
];

const CALLERS: &[&str] = &["k_one", "k_two", "k_three", "k_store", "k_some", "k_drop", "k_own", "k_spoil"];

const PRELUDE: &str = "#include <stdbool.h>\n#include <stdio.h>\n#define ARGKEEP_NO_MAIN\n";

/// Runs each printed caller and its source twin from the same globals through
/// prototype-less pointers and compares the results and the globals after.
/// Every printed caller returns a 4-byte integer and takes pointers and `int`s,
/// so the call reads exactly the width the printed definition returns.
const MAIN: &str = r#"
#define F(f) ((int (*)())(void (*)())f)
static int bad;
static int inputs[5][2] = {{1, 2}, {6, -3}, {0, 9}, {-7, 4}, {100, 31}};
static void reset(void) { sink = 1000; sink2 = 3; for (int i = 0; i < 8; i++) slots[i] = i * 11; }
static int state(void) { int h = sink * 31 + sink2; for (int i = 0; i < 8; i++) h = h * 7 + slots[i]; return h; }
#define RUN(f) for (int k = 0; k < 5; k++) { \
    reset(); int got = F(f)(inputs[k], inputs[k][1]); int gs = state(); \
    reset(); int want = s_##f(inputs[k], inputs[k][1]); \
    if (got != want || gs != state()) { printf("%s on input %d: %d, want %d\n", #f, k, got, want); bad++; } }
#define RUN1(f) for (int k = 0; k < 5; k++) { \
    reset(); int got = F(f)(inputs[k]); int gs = state(); \
    reset(); int want = s_##f(inputs[k]); \
    if (got != want || gs != state()) { printf("%s on input %d: %d, want %d\n", #f, k, got, want); bad++; } }
int main(void) {
  RUN1(k_one) RUN1(k_two) RUN1(k_three) RUN1(k_store) RUN1(k_some) RUN1(k_drop) RUN(k_own) RUN1(k_spoil)
  return bad != 0;
}
"#;

/// The source with every caller renamed `s_<name>`.
fn reference() -> String {
    let mut src = SOURCE.to_string();
    for name in CALLERS {
        src = src.replace(&format!(" {name}("), &format!(" s_{name}("));
    }
    src
}

/// The printed definitions of the `k_*` callers, out of a decompile-all text.
fn printed_callers(text: &str) -> String {
    let mut out = String::new();
    for block in text.split("// Function: ").skip(1) {
        if CALLERS.iter().any(|c| block.starts_with(&format!("{c} @"))) {
            out.push_str(block.split_once('\n').map_or("", |(_, body)| body));
            out.push('\n');
        }
    }
    out
}

#[test]
fn an_argument_kept_across_a_call_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let funcs = CALLEES.iter().chain(CALLERS).copied().collect::<Vec<_>>().join(",");
    let path = common::fixture("argkeep_gcc_O2_x86_64");
    let (text, err, rc) = common::run_kuna(&["decompile-all", path.as_str(), "--functions", funcs.as_str()]);
    assert_eq!(rc, 0, "{err}");
    let callers = printed_callers(&text);
    assert!(callers.contains("take3(") && callers.contains("drop("), "{text}");
    for head in callers.lines().filter(|l| l.contains(" k_") && l.ends_with(')')) {
        let params = head.split_once('(').map_or("", |(_, p)| p.trim_end_matches(')'));
        assert!(
            (head.starts_with("int ") || head.starts_with("unsigned int "))
                && params.split(',').all(|p| p.contains('*') || p.trim_start().starts_with("int ")),
            "the harness calls each caller as `int f()` with pointers and ints: {head}"
        );
    }
    let program = format!("{PRELUDE}{}\n{callers}\n{MAIN}", reference());
    for cc in &compilers {
        for level in ["-O0", "-O2"] {
            let src = common::scratch_file(&format!("argkeep-{cc}{level}"), "c");
            let exe = src.with_extension("exe");
            std::fs::write(&src, &program).unwrap();
            let out = Command::new(cc)
                .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                .args(common::CC_GCC15_DEMOTE)
                .capped_output()
                .expect("spawn the C compiler");
            assert!(
                out.status.success(),
                "{cc} {level} rejected the printed C:\n{}\n{callers}",
                String::from_utf8_lossy(&out.stderr)
            );
            let run = Command::new(&exe).capped_output().expect("run the round trip");
            assert!(
                run.status.success(),
                "the printed C built by {cc} {level} computes another value or faults:\n{}\n{callers}",
                String::from_utf8_lossy(&run.stdout)
            );
        }
    }
}
