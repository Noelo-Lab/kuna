//! (kuna `tailform`) Function tails that hold a loop guard `looptest` drops.
//! The gcc -O2 image is printed with `tailform` off and at its default; the
//! lines each setting prints must appear, and the printed C is compiled beside
//! the fixture source (functions renamed `s_<name>`) under gcc and clang at -O0
//! and -O2: on every input each printed function must return what the source
//! returns, leave the same buffer and log the same values with `note`.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/tailclaim.c");

const FUNCS: &[&str] = &["total", "each", "count_pos", "scaled", "assign_codes", "top_bits"];

const PRELUDE: &str = "#include <string.h>\n#define TAILCLAIM_NO_MAIN\n";

/// Calls each printed function and its source twin on the same arguments and
/// compares the result, the code buffer and the `note` log.
const MAIN: &str = r#"
static int bad;
static long ret[2]; static int codes[2][8]; static long log_[2][64]; static int nlog[2];
static void keep(int k, long r, const int *c) { ret[k] = r; memcpy(codes[k], c, sizeof codes[k]); memcpy(log_[k], seen, sizeof seen); nlog[k] = nseen; }
static void same(const char *what, long a, long b) {
  if (ret[0] != ret[1] || memcmp(codes[0], codes[1], sizeof codes[0]) || nlog[0] != nlog[1] || memcmp(log_[0], log_[1], sizeof log_[0])) {
    printf("%s(%ld, %ld): %ld after %d notes, want %ld after %d\n", what, a, b, ret[0], nlog[0], ret[1], nlog[1]);
    bad++;
  }
}
#define RUN(what, a, b, call, twin) do { int c[8]; \
    memset(c, 0, sizeof c); nseen = 0; memset(seen, 0, sizeof seen); keep(0, (long)(call), c); \
    memset(c, 0, sizeof c); nseen = 0; memset(seen, 0, sizeof seen); keep(1, (long)(twin), c); \
    same(what, a, b); } while (0)
int main(void) {
  static long l[6] = {3, -1, 4, 1, -5, 9};
  static unsigned char len[8] = {2, 3, 1, 3, 2, 0, 4, 1};
  for (long n = -2; n <= 6; n++) {
    RUN("total", n, 0, total((void *)l, n), s_total(l, n));
    RUN("each", n, 1, (each((long)l, n, 1), 0), (s_each(l, n, 1), 0));
    RUN("each", n, 0, (each((long)l, n, 0), 0), (s_each(l, n, 0), 0));
    RUN("count_pos", n, 0, count_pos((void *)l, n), s_count_pos(l, n));
    RUN("count_pos", n, 1, count_pos(0, n), s_count_pos(0, n));
    RUN("scaled", n, 3, scaled((void *)l, n, 3), s_scaled(l, n, 3));
  }
  for (int lo = -1; lo <= 4; lo++)
    for (int hi = -1; hi <= 4; hi++)
      for (int n = 0; n <= 8; n += 4) {
        int c[8];
        memset(c, 0, sizeof c); nseen = 0; assign_codes((void *)c, len, lo, hi, n); keep(0, 0, c);
        memset(c, 0, sizeof c); nseen = 0; s_assign_codes(c, len, lo, hi, n); keep(1, 0, c);
        same("assign_codes", lo * 16 + hi, n);
      }
  static const unsigned long V[] = {0, 1, 2, 5, 0x80, 0xffff, 0x8000000000000000UL, ~0UL};
  for (unsigned i = 0; i < 8; i++)
    for (unsigned j = 1; j < 8; j++)
      RUN("top_bits", (long)V[i], (long)V[j], top_bits(V[i], V[j]), s_top_bits(V[i], V[j]));
  return bad != 0;
}
"#;

/// The settings that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["model"], "assign_codes", "\n  if ((int)a2 <= a3) {"),
    (&["off"], "assign_codes", "\n  if (a3 < (int)a2)"),
    (&["model", "off"], "assign_codes", "while (a4 > v1) {"),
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
fn tails_holding_a_dropped_loop_guard_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("tailclaim_gcc_O2_x86_64");
    for value in ["off", "model"] {
        // exitjoin keeps the guard's return joined with the loop's exit, so
        // the binary's guard clause prints only with it off.
        let exitjoin = if value == "off" { "off" } else { "on" };
        let args = [
            "decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "tailform", value, "--option",
            "exitjoin", exitjoin,
        ];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "tailform {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} tailform {value}, {line:?}:\n{body}");
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("tailclaim-{value}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (tailform {value}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with tailform {value} and built by {cc} {level} returns another value, \
                     leaves another buffer or logs other values:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
