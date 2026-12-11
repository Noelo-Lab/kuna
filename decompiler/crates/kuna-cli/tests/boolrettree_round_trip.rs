//! (kuna `boolbranch tree`) A statement tail of an optimized function that
//! only tests and returns 1, 0 or a 0/1 value returns one `&&`/`||`
//! expression.  The gcc -O2 image is printed with `boolbranch return` and with
//! `tree`; the functions `tree` re-spells must print the form each value
//! gives, the neighbours must print the same under both, and the printed C is
//! compiled beside the fixture source (functions renamed `s_<name>`, the
//! helpers kept) under gcc and clang at -O0 and -O2: every printed function
//! must return what the source returns and call the helpers as often as the
//! source does (`knob` counts the calls).
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/boolrettree.c");

const FUNCS: &[&str] =
    &["both", "match", "any3", "neither", "pick", "two_values", "all3", "chain_calls", "any_neg", "same"];

const PRELUDE: &str = "#include <stdio.h>\n#include <stdbool.h>\n#include <stddef.h>\n#define BOOLRETTREE_NO_MAIN\n";

/// Calls each printed function and its source twin through prototype-less
/// pointers on the same inputs and compares what each returns and how often
/// it called the helpers.  Every source result is 0 to 5 and a printed
/// `bool` sets only the low byte of the return register, so the low byte is
/// compared.
const MAIN: &str = r#"
#define F(f) ((unsigned long (*)())(void (*)())f)
static int bad;
static void check(const char *what, unsigned i, long long got, long long want) {
  if (got != want) { printf("%s [%u]: %llx, want %llx\n", what, i, got, want); bad++; }
}
#define SAME(name, call_printed, call_source) do { \
    knob = 0; long long r1 = (unsigned char)(call_printed); int k1 = knob; \
    knob = 0; long long r2 = (call_source); \
    check(name, i, r1, r2); check(name " calls", i, k1, knob); } while (0)
int main(void) {
  static const int V[] = {-3, -1, 0, 1, 2, 3, 4, 7, 9, 255};
  for (unsigned i = 0; i < 1000; i++) {
    int a = V[i % 10], b = V[(i / 10) % 10], c = V[(i / 100) % 10];
    int arr[3] = {a, b, c};
    struct rec r = {a, b, c};
    SAME("both", F(both)(a), s_both(a));
    SAME("match", F(match)(i % 7 == 0 ? 0 : &arr[0], b), s_match(i % 7 == 0 ? 0 : &arr[0], b));
    SAME("any3", F(any3)(&r), s_any3(&r));
    SAME("neither", F(neither)(a), s_neither(a));
    SAME("pick", F(pick)(a), s_pick(a));
    SAME("two_values", F(two_values)(a, b), s_two_values(a, b));
    SAME("all3", F(all3)(arr), s_all3(arr));
    SAME("chain_calls", F(chain_calls)(a), s_chain_calls(a));
    SAME("any_neg", F(any_neg)(arr), s_any_neg(arr));
    SAME("same", F(same)(a, b), s_same(a, b));
  }
  return bad != 0;
}
"#;

/// Each re-spelled function and the text printed with `return` and with `tree`.
const CHANGED: &[(&str, &str, &str)] = &[
    ("match", "  if (!a0)\n    return 0;\n  return *a0 == a1;", "  return ((a0 != NULL) && (*a0 == a1));"),
    (
        "neither",
        "  if (ready(a0))\n    return 0;\n  return valid((int)a0 + 1) == 0;",
        "  return ((!ready(a0)) && (valid((int)a0 + 1) == 0));",
    ),
    (
        "all3",
        "  if ((*a0 == 1) && (a0[1] == 2))\n    return a0[2] == 3;\n  return 0;",
        "  return (((*a0 == 1) && (a0[1] == 2)) && (a0[2] == 3));",
    ),
    (
        "chain_calls",
        "    return ready((int)a0 + 1) != 0;\n  return 0;",
        "  return (((ready(a0)) && (valid(a0 & 0xffffffff))) && (ready((int)a0 + 1) != 0));",
    ),
];

/// The neighbours, which print the same under both values: a returned value
/// that is not known to be 0 (`both`), a statement in front of the last test
/// (`any_neg`), a constant other than 0 and 1 (`pick`) and a select that
/// computes both values (`two_values`).
const KEPT: &[(&str, &str)] = &[
    ("both", "  if (!(int)v1)\n    return v1;"),
    ("any_neg", "    return ready(v1) != 0;\n  }\n  return 1;"),
    ("pick", "  if (!ready(a0))\n    return 5;"),
    ("two_values", "    v1 = a0 == 4;\n  return v1;"),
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
        src = src.replace(&format!("int {name}("), &format!("int s_{name}("));
    }
    src
}

#[test]
fn a_returned_decision_tree_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("boolrettree_gcc_O2_x86_64");
    for value in ["return", "tree"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "boolbranch", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "boolbranch {value}: {err}");
        for &(name, ret, tree) in CHANGED {
            let body = function(&text, name);
            let (want, not) = if value == "tree" { (tree, ret) } else { (ret, tree) };
            assert!(body.contains(want) && !body.contains(not), "{name} boolbranch {value}:\n{body}");
        }
        for &(name, kept) in KEPT {
            let body = function(&text, name);
            assert!(body.contains(kept), "{name} boolbranch {value}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("boolrettree-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (boolbranch {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with boolbranch {value} and built by {cc} {level} computes a different value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
