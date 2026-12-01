//! A value gcc -O2 keeps in EAX across a call to a local function that never
//! writes it is printed as the caller's value, not as the callee's result. The
//! gcc -O2 image of `callkeep.c` is printed with default options, and the
//! printed C is compiled beside the fixture source (functions renamed
//! `s_<name>`) under gcc and clang at -O0 and -O2: every printed caller must
//! return what the source returns and leave the globals as the source does.
//! The callees cover a memory-only body (`w_mem`), one that calls it
//! (`w_outer`), a recursive one (`w_rec`), one that writes an argument register
//! (`w_sh`), and the controls that do write EAX: on every path (`w_quot`), on
//! one path (`w_div`, the hand-written `a_maybe`) and through the function it
//! calls (`c_wrap`). `k_keep` returns a value kept across `call w_mem; ret`. A caller printed with `w_mem(...)` as its running sum
//! returns another value.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/callkeep.c");

const FUNCS: &[&str] = &[
    "w_mem", "w_quot", "w_div", "w_sh", "w_outer", "w_rec", "c_val", "c_wrap", "k_mem", "k_quot", "k_div",
    "k_sh", "k_outer", "k_rec", "k_keep", "k_wrap", "k_maybe",
];

const PRELUDE: &str = "#include <stdbool.h>\n#include <stdio.h>\n#define CALLKEEP_NO_MAIN\n";

/// Runs each printed caller and its source twin from the same globals through
/// prototype-less pointers and compares the results and the globals after.
const MAIN: &str = r#"
#define F(f) ((long (*)())(void (*)())f)
static int bad;
static int arrs[4][6] = {{1, 3, 4, 5, 8, 9}, {2, 4, 6, 8, 10, 12}, {7, 7, 7, 7, 7, 7}, {-3, 5, -7, 9, 0, 11}};
static int args[5] = {1, 2, 5, -4, 100};
static void reset(void) { sink = 1000; sink2 = 3; }
static void same(const char *what, int k, long got, int gs, int gs2, int want) {
  if ((int)got != want || gs != sink || gs2 != sink2) {
    printf("%s on input %d: %ld (sink %d, sink2 %d), want %d (sink %d, sink2 %d)\n", what, k, got, gs, gs2, want, sink, sink2);
    bad++;
  }
}
#define ARR(f) for (int k = 0; k < 4; k++) { \
    reset(); long got = F(f)(arrs[k], 6); int gs = sink, gs2 = sink2; \
    reset(); same(#f, k, got, gs, gs2, s_##f(arrs[k], 6)); }
#define ONE(f) for (int k = 0; k < 5; k++) { \
    reset(); long got = F(f)(args[k]); int gs = sink, gs2 = sink2; \
    reset(); same(#f, k, got, gs, gs2, s_##f(args[k])); }
int main(void) {
  ARR(k_mem) ARR(k_quot) ARR(k_div) ARR(k_sh) ARR(k_outer) ARR(k_rec)
  ONE(k_keep) ONE(k_wrap) ONE(k_maybe)
  return bad != 0;
}
"#;

/// The source with every fixture function renamed `s_<name>`.
fn reference() -> String {
    let mut src = SOURCE.to_string();
    for name in FUNCS {
        src = src.replace(&format!(" {name}("), &format!(" s_{name}("));
    }
    src
}

#[test]
fn a_value_kept_in_eax_across_a_call_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("callkeep_gcc_O2_x86_64");
    let (text, err, rc) = common::run_kuna(&[
        "decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "protoorder", "cycles",
    ]);
    assert_eq!(rc, 0, "{err}");
    assert!(!text.contains("= w_mem(") && !text.contains("= w_outer(") && !text.contains("= w_rec("), "{text}");
    let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
    for cc in &compilers {
        for level in ["-O0", "-O2"] {
            let src = common::scratch_file(&format!("callkeep-{cc}{level}"), "c");
            let exe = src.with_extension("exe");
            std::fs::write(&src, &program).unwrap();
            let out = Command::new(cc)
                .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                .args(common::CC_GCC15_DEMOTE)
                .capped_output()
                .expect("spawn the C compiler");
            assert!(
                out.status.success(),
                "{cc} {level} rejected the printed C:\n{}\n{text}",
                String::from_utf8_lossy(&out.stderr)
            );
            let run = Command::new(&exe).capped_output().expect("run the round trip");
            assert!(
                run.status.success(),
                "the printed C built by {cc} {level} computes another value or faults:\n{}\n{text}",
                String::from_utf8_lossy(&run.stdout)
            );
        }
    }
}
