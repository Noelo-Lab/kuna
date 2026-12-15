//! A free-and-return tail that taildup copied to each of its gotos is printed
//! once per path, not again after the function's last `return`: the gcc -O2
//! image of `scan_groups` ends at its own return, and the printed function,
//! compiled beside the fixture source (renamed `s_scan_groups`) under gcc and
//! clang at -O0 and -O2, returns what the source returns and makes the same
//! calls in the same order on every input.
use crate::common;
use crate::common::process::Capped;
use common::process;
use std::process::Command;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/deadtail.c");

const PRELUDE: &str =
    "typedef struct { void *field_0x0; unsigned int field_0x8; unsigned long field_0x10; } struct_0;\n";

const MAIN: &str = r#"
#include <stdio.h>
long scan_groups(struct vol *v, int flags, unsigned start, unsigned count);
int main(void) {
  int bad = 0;
  static const unsigned long nb[] = {3, 20, 50, 51, 54, 100};
  for (unsigned i = 0; i < sizeof nb / sizeof nb[0]; i++)
    for (int flags = 0; flags <= 4; flags++)
      for (unsigned start = 0; start < 3; start++)
        for (unsigned count = 0; count < 12; count += 3) {
          struct vol v = {(void *)(unsigned long)(i & 1), 9, nb[i]};
          sink = 0; long got = scan_groups(&v, flags, start, count); unsigned long gs = sink;
          sink = 0; long want = s_scan_groups(&v, flags, start, count); unsigned long ws = sink;
          if (got != want || gs != ws) {
            printf("scan_groups(%lu,%d,%u,%u) = %ld/%lx, want %ld/%lx\n", nb[i], flags, start, count, got, gs, want, ws);
            bad++;
          }
        }
  return bad != 0;
}
"#;

#[test]
fn a_copied_return_tail_is_not_printed_again_and_round_trips() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(
        !compilers.is_empty(),
        "the round trip requires a C compiler"
    );
    let path = common::fixture("deadtail_gcc_O2_x86_64");
    let (text, err, rc) =
        common::run_kuna(&["decompile-all", path.as_str(), "--functions", "scan_groups"]);
    assert_eq!(rc, 0, "{err}");
    let body = text.trim_end();
    assert!(
        body.lines()
            .rev()
            .nth(1)
            .is_some_and(|l| l.starts_with("  return ")),
        "{text}"
    );
    let lines: Vec<&str> = body.lines().collect();
    for pair in lines.windows(2) {
        assert!(
            !(pair[0].starts_with("  return ")
                && pair[1].starts_with("  ")
                && !pair[1].starts_with("   ")),
            "a statement follows the function-level return:\n{text}"
        );
    }
    // The printed function goes in its own unit: its calls pass the arguments
    // the binary passes, which need not match the source's prototypes.
    let printed = format!("{PRELUDE}{text}");
    let reference = format!(
        "{}\n{MAIN}",
        SOURCE.replace("long scan_groups(", "long s_scan_groups(")
    );
    for cc in &compilers {
        for level in ["-O0", "-O2"] {
            let p = common::scratch_file(&format!("deadtail-printed-{cc}{level}"), "c");
            let r = common::scratch_file(&format!("deadtail-source-{cc}{level}"), "c");
            let exe = p.with_extension("exe");
            std::fs::write(&p, &printed).unwrap();
            std::fs::write(&r, &reference).unwrap();
            let out = Command::new(cc)
                .args([
                    "-std=gnu11",
                    "-w",
                    "-fwrapv",
                    level,
                    "-o",
                    exe.to_str().unwrap(),
                ])
                .args([p.to_str().unwrap(), r.to_str().unwrap()])
                .args(common::CC_GCC15_DEMOTE)
                .capped_output()
                .expect("spawn the C compiler");
            assert!(
                out.status.success(),
                "{cc} {level} rejected the printed C:\n{}\n{text}",
                String::from_utf8_lossy(&out.stderr)
            );
            let run = Command::new(&exe)
                .capped_output()
                .expect("run the round trip");
            assert!(
                run.status.success(),
                "the printed scan_groups built by {cc} {level} computes another value or makes other calls:\n{}\n{text}",
                String::from_utf8_lossy(&run.stdout)
            );
        }
    }
}
