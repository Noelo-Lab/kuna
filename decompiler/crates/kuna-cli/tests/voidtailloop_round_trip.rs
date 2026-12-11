//! (kuna `voidtailreturn break`) A bare `return;` inside the loop a void
//! function ends with, printed as `break;`.  The image is printed with
//! `voidtailreturn on` and with the default, each loop exit must print the
//! form each value gives, and the printed C is compiled beside the fixture
//! source (functions renamed `s_<name>`) under gcc and clang at -O0 and -O2:
//! every printed function must leave the state the source leaves and call
//! `step` and `refill` as often.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/voidtailloop.c");

const FUNCS: &[&str] = &["skip", "sum_until", "sum_then_mark"];

/// The fixture's struct as the printed C names it.
const PRELUDE: &str = "#define VOIDTAILLOOP_NO_MAIN\n\
typedef struct { void *field_0x0; void *field_0x8; int refills; } struct_0;\n";

/// Calls each printed function and its source twin from the same state and
/// compares what each leaves behind and how often it calls out.
const MAIN: &str = r#"
#define F(ret, f) ((ret (*)())(void (*)())f)
static int bad;
static void check(const char *what, int i, long long got, long long want) {
  if (got != want) { printf("%s [%d]: %llx, want %llx\n", what, i, got, want); bad++; }
}
int main(void) {
  int i = 0;
  for (long lines = 0; lines < 7; lines++) {
    for (int refills = 0; refills < 3; refills++, i++) {
      char t1[] = "a\nbb\n\nc\n", t2[] = "a\nbb\n\nc\n";
      struct filter f1 = { t1, t1 + sizeof t1 - 2, refills }, f2 = { t2, t2 + sizeof t2 - 2, refills };
      int c0 = calls;
      F(void, skip)(&f1, lines);
      int c1 = calls;
      s_skip(&f2, lines);
      check("skip pos", i, f1.pos - t1, f2.pos - t2);
      check("skip refills", i, f1.refills, f2.refills);
      check("skip calls", i, c1 - c0, calls - c1);
    }
  }
  for (int neg = -1; neg < 6; neg++) {
    for (int n = 0; n < 6; n++, i++) {
      int a[6] = { 3, 5, 7, 11, 13, 17 };
      if (neg >= 0)
        a[neg] = -1;
      long o1 = 2, o2 = 2;
      int c0 = calls;
      F(void, sum_until)(a, n, &o1);
      int c1 = calls;
      s_sum_until(a, n, &o2);
      check("sum_until", i, o1, o2);
      check("sum_until calls", i, c1 - c0, calls - c1);
      o1 = 2, o2 = 2;
      c0 = calls;
      F(void, sum_then_mark)(a, n, &o1);
      c1 = calls;
      s_sum_then_mark(a, n, &o2);
      check("sum_then_mark", i, o1, o2);
      check("sum_then_mark calls", i, c1 - c0, calls - c1);
    }
  }
  return bad != 0;
}
"#;

/// The exits of skip and sum_until, and sum_then_mark's, as printed with `on`
/// and with the default.
const EXITS: [(&str, &str, &str); 3] = [
    ("skip", "    else if (!refill(a0))\n      return;\n", "    else if (!refill(a0))\n      break;\n"),
    ("sum_until", "    if (step(v2))\n      return;\n", "    if (step(v2))\n      break;\n"),
    ("sum_then_mark", "      if (step(v2))\n        return;\n", "      if (step(v2))\n        return;\n"),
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
fn loop_exits_to_the_function_end_round_trip_as_break() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("voidtailloop_gcc_O2_x86_64");
    for value in ["on", "break"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "voidtailreturn", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "voidtailreturn {value}: {err}");
        for (name, on, brk) in EXITS {
            let body = function(&text, name);
            let (want, not) = if value == "on" { (on, brk) } else { (brk, on) };
            assert!(body.contains(want) && (want == not || !body.contains(not)), "{name} voidtailreturn {value}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("voidtailloop-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (voidtailreturn {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with voidtailreturn {value} and built by {cc} {level} computes a different value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
