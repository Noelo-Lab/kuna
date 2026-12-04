//! An array of pointers is declared a pointer to a pointer (option `ptrptr`).
//! The gcc -O0 and -O2 images of `ptrptr_x86_64.c` are exported with the
//! option on and off, and the printed C is compiled beside the fixture source
//! (functions renamed `s_<name>`) under gcc and clang: every printed function
//! must compute what the source does, and with the option on the witnesses take
//! `char **` while the controls keep their word arrays (`w_grow`'s `void *`
//! element names no element type).
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/ptrptr_x86_64.c");

const FUNCS: &[&str] = &["w_cmp", "w_walk", "w_out", "w_grow", "c_words", "c_list", "c_db", "c_span"];

const PRELUDE: &str = "#include <stdbool.h>\n#define PTRPTR_NO_MAIN\n";

/// Calls each printed function and its source twin through prototype-less
/// pointers on the same inputs and compares results and stored values.  A
/// comparison result is compared by sign, which is all C fixes (gcc folds an
/// inlined `strcmp` of two literals to 1, glibc returns the byte difference),
/// and the printed word stores into a record need `-fno-strict-aliasing`.
const MAIN: &str = r#"
#define F(f) ((long (*)())(void (*)())f)
static int bad;
static void same(const char *what, long got, long want) {
  if (got != want) { printf("%s: %ld, want %ld\n", what, got, want); bad++; }
}
static long sign(long v) { return (v > 0) - (v < 0); }
int main(void) {
  char *av[] = { "x", "he=llo", "go", 0 };
  char *bv[] = { "go", "", "no equals", 0 };
  same("w_cmp", sign((int)F(w_cmp)(&av[0], &av[1])), sign(s_w_cmp(&av[0], &av[1])));
  same("w_cmp swapped", sign((int)F(w_cmp)(&bv[0], &av[0])), sign(s_w_cmp(&bv[0], &av[0])));
  same("w_walk", (int)F(w_walk)(av), s_w_walk(av));
  same("w_walk empty", (int)F(w_walk)(bv), s_w_walk(bv));
  for (int k = 0; k < 2; k++) {
    char *o1 = 0, *o2 = 0, *s = k ? bv[2] : av[1];
    same("w_out", (unsigned char)F(w_out)(&o1, s), s_w_out(&o2, s));
    same("w_out *out", (long)o1, (long)o2);
  }
  void *b1 = malloc(4), *b2 = malloc(4);
  same("w_grow", (int)F(w_grow)(&b1, 64), s_w_grow(&b2, 64));
  same("w_grow *buf", b1 != 0, b2 != 0);
  free(b1);
  free(b2);
  long w[3] = { (long)"four", 5, 7 };
  same("c_words", F(c_words)(w, 3), s_c_words(w, 3));
  same("c_words one", F(c_words)(w, 1), s_c_words(w, 1));
  struct node n3 = { 0 }, n2 = { &n3 }, n1 = { &n2 };
  same("c_list", (int)F(c_list)(&n1), s_c_list(&n1));
  struct db d1 = { 0 }, d2 = { 0 };
  F(c_db)(&d1, av[1], 42L);
  s_c_db(&d2, av[1], 42);
  same("c_db head", (long)d1.head, (long)d2.head);
  same("c_db tail", (long)d1.tail, (long)d2.tail);
  same("c_db stamp", d1.stamp, d2.stamp);
  long p1 = 0, p2 = 0;
  F(c_span)(&p1, av[1]);
  s_c_span(&p2, av[1]);
  same("c_span", p1, p2);
  return bad != 0;
}
"#;

/// The source with every exported function renamed `s_<name>`.
fn reference() -> String {
    let mut src = SOURCE.to_string();
    for name in FUNCS {
        src = src.replace(&format!(" {name}("), &format!(" s_{name}("));
    }
    src
}

fn export(fixture: &str, option: &str) -> String {
    let path = common::fixture(fixture);
    let funcs = FUNCS.join(",");
    let (text, err, rc) = common::run_kuna(&[
        "decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "ptrptr", option,
    ]);
    assert_eq!(rc, 0, "{err}");
    text.lines().filter(|l| !l.starts_with("// Function: ")).collect::<Vec<_>>().join("\n")
}

#[test]
fn an_array_of_pointers_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the ptrptr round trip requires a C compiler");
    let reference = reference();
    for fixture in ["ptrptr_gcc_O0_x86_64", "ptrptr_gcc_O2_x86_64"] {
        for option in ["on", "off"] {
            let text = export(fixture, option);
            let witnesses = ["w_cmp(char **a0,char **a1)", "w_walk(char **a0)", "w_out(char **a0,char *a1)"];
            for w in witnesses {
                assert_eq!(text.contains(w), option == "on", "{fixture} {option}: `{w}`:\n{text}");
            }
            assert!(text.contains("c_db(unsigned long *a0,char *a1,unsigned long a2)"), "{fixture} {option}:\n{text}");
            for control in ["w_grow(void **", "c_words(char **", "c_list(char **", "c_span(char **"] {
                assert!(!text.contains(control), "{fixture} {option}: `{control}`:\n{text}");
            }
            let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
            for cc in &compilers {
                for level in ["-O0", "-O2"] {
                    let src = common::scratch_file(&format!("ptrptr-{fixture}-{option}-{cc}{level}"), "c");
                    let exe = src.with_extension("exe");
                    std::fs::write(&src, &program).unwrap();
                    let out = Command::new(cc)
                        .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", level])
                        .args(["-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                        .args(common::CC_GCC15_DEMOTE)
                        .capped_output()
                        .expect("spawn the C compiler");
                    assert!(
                        out.status.success(),
                        "{cc} {level} rejected the printed C ({fixture}, option {option}):\n{}\n{text}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                    let run = Command::new(&exe).capped_output().expect("run the round trip");
                    assert!(
                        run.status.success(),
                        "the printed C ({fixture}, option {option}) built by {cc} {level} computes another value:\n{}\n{text}",
                        String::from_utf8_lossy(&run.stdout)
                    );
                }
            }
        }
    }
}
