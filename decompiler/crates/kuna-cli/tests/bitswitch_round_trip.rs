//! (kuna `loweredswitch auto`) A switch gcc -O0 lowered to a range check and
//! constant-mask bit tests prints as the switch again. The gcc -O0 image is
//! printed with `loweredswitch on`, which keeps the bit tests, and with the
//! default `auto`, which re-rolls them; each form is checked, and the printed C
//! is compiled beside the fixture source (functions renamed `s_<name>`) under
//! gcc at -O0, and clang at -O0 when it is installed: for one mask, two and
//! three masks and a minimum offset, every input from `min - 2` to `min + 66`
//! must return (and leave `hits`) as the source does. `still_open` and
//! `first_open` test a pointer for null in front of the switch and `continue`
//! or `break` on it, as openssh's `channel_still_open` does; re-rolled, the test
//! must print in front of the switch, and on arrays with null entries first, in
//! the middle and last, and entries the default takes (`abort` turned into a
//! `longjmp`), each must return and stop where the source does.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/bitswitch.c");

const FUNCS: &[&str] = &["one_mask", "two_masks", "offset_char", "three_masks", "counted"];

/// The loops over pointers, with the statement their null test runs.
const LOOPS: &[(&str, &str)] = &[("still_open", "continue;"), ("first_open", "break;")];

const PRELUDE: &str = r#"#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <setjmp.h>
#define BITSWITCH_NO_MAIN
static jmp_buf jb;
static volatile int stopped;
#define abort() (stopped = 1, longjmp(jb, 1))
"#;

/// Calls each printed function and its source twin through prototype-less
/// pointers on every input from the lowest case value minus 2 to 66 above it.
const MAIN: &str = r#"
#define F(f) ((unsigned long (*)())(void (*)())f)
static int bad;
static void check(const char *what, int v, long long got, long long want) {
  if (got != want) { printf("%s(%d): %lld, want %lld\n", what, v, got, want); bad++; }
}
int main(void) {
  for (int v = 0 - 2; v <= 0 + 66; v++) check("one_mask", v, (int)F(one_mask)(v), s_one_mask(v));
  for (int v = 1 - 2; v <= 1 + 66; v++) check("two_masks", v, (int)F(two_masks)(v), s_two_masks(v));
  for (int v = 'a' - 2; v <= 'a' + 66; v++) check("offset_char", v, (int)F(offset_char)(v), s_offset_char((unsigned char)v));
  for (int v = 100 - 2; v <= 100 + 66; v++) check("three_masks", v, (int)F(three_masks)(v), s_three_masks(v));
  for (int v = 40 - 2; v <= 40 + 66; v++) {
    hits = 0;
    F(counted)(v);
    int got = hits;
    hits = 0;
    s_counted(v);
    check("counted", v, got, hits);
  }
  struct chan c[16], below = {-1, 0}, above = {77, 0};
  for (int t = 0; t < 16; t++) { c[t].type = t; c[t].id = t; }
  struct chan *in[][4] = {
    {NULL, &c[0], &c[13], &c[1]}, {&c[2], NULL, &c[3], &c[4]}, {&c[5], &c[9], &c[11], NULL},
    {NULL, &c[12], NULL, &c[7]}, {&c[0], &c[10], NULL, NULL}, {&c[3], NULL, &c[6], &c[1]},
    {&c[13], &c[14], NULL, &c[1]}, {NULL, &below, NULL, NULL}, {&above, NULL, NULL, &c[2]},
  };
#define LOOP(f) do { volatile long r1 = -7, r2 = -7; int k1, k2; \
    stopped = 0; if (!setjmp(jb)) r1 = (int)F(f)(in[k], n); k1 = stopped; \
    stopped = 0; if (!setjmp(jb)) r2 = s_##f(in[k], n); k2 = stopped; \
    check(#f, (int)(k * 8 + n), r1, r2); check(#f " stop", (int)(k * 8 + n), k1, k2); } while (0)
  for (unsigned k = 0; k < sizeof in / sizeof in[0]; k++)
    for (unsigned n = 0; n <= 4; n++) { LOOP(still_open); LOOP(first_open); }
  return bad != 0;
}
"#;

/// The printed function `name`, from its header comment to the next.
fn function<'a>(text: &'a str, name: &str) -> &'a str {
    let start = text.find(&format!("// Function: {name} @")).unwrap_or_else(|| panic!("no {name}:\n{text}"));
    let rest = &text[start + 1..];
    &text[start..start + 1 + rest.find("// Function:").unwrap_or(rest.len())]
}

/// The source with every fixture function renamed `s_<name>`.
fn reference() -> String {
    let mut src = SOURCE.to_string();
    for name in FUNCS.iter().chain(LOOPS.iter().map(|(name, _)| name)) {
        src = src.replace(&format!(" {name}("), &format!(" s_{name}("));
    }
    src
}

#[test]
fn a_bit_test_switch_round_trips_through_the_printed_c() {
    let mut compilers = vec!["gcc"];
    if process::optional_output(Command::new("clang").arg("--version")).is_some() {
        compilers.push("clang");
    }
    assert!(process::optional_output(Command::new("gcc").arg("--version")).is_some(), "the round trip requires gcc");
    let reference = reference();
    let funcs: Vec<&str> = FUNCS.iter().copied().chain(LOOPS.iter().map(|&(name, _)| name)).collect();
    let funcs = funcs.join(",");
    let path = common::fixture("bitswitch_gcc_O0_x86_64");
    for value in ["on", "auto"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "loweredswitch", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "loweredswitch {value}: {err}");
        for name in FUNCS {
            let body = function(&text, name);
            let switched = body.contains("switch(a0)");
            let bits = body.contains(" >> ") || body.contains(" << ");
            assert_eq!((switched, bits), (value == "auto", value == "on"), "{name} loweredswitch {value}:\n{body}");
        }
        for (name, jump) in LOOPS {
            let body = function(&text, name);
            let lines: Vec<&str> = body.lines().map(str::trim).collect();
            let switch = lines.iter().position(|l| l.starts_with("switch("));
            let bits = body.contains(" << ");
            assert_eq!((switch.is_some(), bits), (value == "auto", value == "on"), "{name} loweredswitch {value}:\n{body}");
            if let Some(at) = switch {
                let test = lines[at - 1];
                assert!(
                    test.starts_with("if (!a0[") && test.ends_with(jump),
                    "{name}: the null test must {jump} in front of the switch:\n{body}"
                );
            }
        }
        if value == "auto" {
            let labels = |name: &str| -> Vec<String> {
                function(&text, name).lines().filter_map(|l| l.trim().strip_prefix("case ")).map(|l| l.trim_end_matches(':').to_string()).collect()
            };
            assert_eq!(labels("one_mask"), ["2", "6", "10", "0xb"]);
            assert_eq!(labels("offset_char"), ["'a'", "'e'", "'i'", "'o'", "'u'", "'b'", "'c'", "'d'"]);
        }
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            let src = common::scratch_file(&format!("bitswitch-{value}-{cc}"), "c");
            let exe = src.with_extension("exe");
            std::fs::write(&src, &program).unwrap();
            let out = Command::new(cc)
                .args(["-std=gnu11", "-w", "-fwrapv", "-O0", "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                .args(common::CC_GCC15_DEMOTE)
                .capped_output()
                .expect("spawn the C compiler");
            assert!(
                out.status.success(),
                "{cc} -O0 rejected the printed C (loweredswitch {value}):\n{}\n{text}",
                String::from_utf8_lossy(&out.stderr)
            );
            let run = Command::new(&exe).capped_output().expect("run the round trip");
            assert!(
                run.status.success(),
                "the image printed with loweredswitch {value} and built by {cc} -O0 computes a different value:\n{}\n{text}",
                String::from_utf8_lossy(&run.stdout)
            );
        }
    }
}
