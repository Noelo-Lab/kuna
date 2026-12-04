//! (kuna `condfold`) A chain of tests that all branch to one call that does not
//! return prints as one `if` over the `||` chain with the call as its body and
//! the rest after it; under the default `auto` an optimized function also folds a
//! chain into any block only it enters.  Each image is printed with the setting
//! that leaves the chains alone and with the default, the chains must print the
//! form each setting gives, and the printed C is compiled beside the fixture
//! source (functions renamed `s_<name>`, the helpers kept) under gcc and clang at
//! -O0 and -O2.  `put` fails at each of its calls in turn and `exit` (inside
//! `fatal`) is a `longjmp`; every printed function must return, store, stop and
//! pass on the value the source does, and make the same `put` calls in the same
//! order.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/fatalchain.c");

const FUNCS: &[&str] = &["reply", "compose", "twice", "wide"];

const PRELUDE: &str = r#"#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <setjmp.h>
#define FATALCHAIN_NO_MAIN
static jmp_buf jb;
static volatile int stopped;
static int last_r, buf;
static const char *last_what;
#define fprintf(f, fmt, w, r) (last_what = (w), last_r = (r))
#define exit(c) (stopped = 2 + (c), longjmp(jb, 1))
"#;

/// Calls each printed function and its source twin through prototype-less
/// pointers, with `put` failing at call `i / 2` (never for 0).
const MAIN: &str = r#"
#define F(ret, f) ((ret (*)())(void (*)())f)
static int bad;
static void check(const char *what, int i, long long got, long long want) {
  if (got != want) { printf("%s [%d]: %llx, want %llx\n", what, i, got, want); bad++; }
}
static int differ(const char *a, const char *b) { return (a == 0 || b == 0) ? a != b : strcmp(a, b) != 0; }
#define RESET() (buf = b0, sink = 0, steps = 0, order = 0, last_r = 0, last_what = 0, stopped = 0)
#define RUN(call, twin) do { volatile long long r1 = 0, r2 = 0; int k1, b1, s1, l1; unsigned o1; const char *w1; \
    RESET(); if (!setjmp(jb)) r1 = (long long)(call); \
    k1 = stopped; b1 = buf; s1 = sink; o1 = order; l1 = last_r; w1 = last_what; \
    RESET(); if (!setjmp(jb)) r2 = (long long)(twin); \
    check(#call, i, r1, r2); check(#call " stop", i, k1, stopped); check(#call " order", i, o1, order); \
    check(#call " fatal value", i, l1, last_r); check(#call " fatal text", i, differ(w1, last_what), 0); \
    check(#call " buf", i, b1, buf); check(#call " sink", i, s1, sink); } while (0)
int main(void) {
  for (int i = 0; i < 20; i++) {
    int b0 = (i & 1) ? 90 : 0;
    fail_at = i / 2;
    RUN((F(void, reply)(&buf, 1, 2, 3), 0), (s_reply(&buf, 1, 2, 3), 0));
    RUN(F(int, compose)(&buf, 5, 6), s_compose(&buf, 5, 6));
    RUN(F(int, twice)(&buf, 4), s_twice(&buf, 4));
    RUN(F(int, twice)((int *)0, 4), s_twice((int *)0, 4));
    RUN((F(void, wide)(&buf, 3), 0), (s_wide(&buf, 3), 0));
  }
  return bad != 0;
}
"#;

/// Each image, and for the functions the option re-spells there the text printed
/// with `condfold off` and with the default.
const IMAGES: &[(&str, &[(&str, &str, &str)])] = &[
    (
        "fatalchain_gcc_O2_x86_64",
        &[
            ("reply", "  if (!v1) {\n    v1 = put(a0,", "  if (((v1) || (v1 = put(a0,"),
            ("twice", "      fatal(v2,\"second\"); // no-return\n", "    fatal(v2,\"second\"); // no-return\n  return *a0;"),
        ],
    ),
    (
        "fatalchain_gcc_O0_x86_64",
        &[
            ("reply", "  if (!v1) {\n    v1 = put(a0,", "  if (((v1) || (v1 = put(a0,"),
            ("compose", "        sink = *a0;", "    fatal(v1,\"compose\"); // no-return\n  sink = *a0;"),
        ],
    ),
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
fn a_chain_into_a_no_return_call_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    for &(image, changed) in IMAGES {
        let path = common::fixture(image);
        for opt in ["off", "default"] {
            let mut args = vec!["decompile-all", path.as_str(), "--functions", funcs.as_str()];
            if opt == "off" {
                args.extend(["--option", "condfold", "off"]);
            }
            let (text, err, rc) = common::run_kuna(&args);
            assert_eq!(rc, 0, "{image} condfold {opt}: {err}");
            for &(name, off, on) in changed {
                let body = function(&text, name);
                let (want, not) = if opt == "off" { (off, on) } else { (on, off) };
                assert!(body.contains(want) && !body.contains(not), "{image} {name} condfold {opt}:\n{body}");
            }
            let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
            for cc in &compilers {
                for level in ["-O0", "-O2"] {
                    let src = common::scratch_file(&format!("fatalchain-{image}-{opt}-{cc}{level}"), "c");
                    let exe = src.with_extension("exe");
                    std::fs::write(&src, &program).unwrap();
                    let out = Command::new(cc)
                        .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                        .args(common::CC_GCC15_DEMOTE)
                        .capped_output()
                        .expect("spawn the C compiler");
                    assert!(
                        out.status.success(),
                        "{cc} {level} rejected the printed C ({image}, condfold {opt}):\n{}\n{text}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                    let run = Command::new(&exe).capped_output().expect("run the round trip");
                    assert!(
                        run.status.success(),
                        "{image} printed with condfold {opt} and built by {cc} {level} behaves differently:\n{}\n{text}",
                        String::from_utf8_lossy(&run.stdout)
                    );
                }
            }
        }
    }
}

const CHAIN_SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/chainfold.c");

const CHAIN_FUNCS: &[&str] = &["send", "store", "commit"];

const CHAIN_PRELUDE: &str = r#"#include <stdio.h>
#include <stdlib.h>
#define CHAINFOLD_NO_MAIN
static int buf;
"#;

const CHAIN_MAIN: &str = r#"
#define F(ret, f) ((ret (*)())(void (*)())f)
static int bad;
static void check(const char *what, int i, long long got, long long want) {
  if (got != want) { printf("%s [%d]: %llx, want %llx\n", what, i, got, want); bad++; }
}
#define RESET() (buf = b0, sink = 0, steps = 0, order = 0, errors = 0)
#define RUN(call, twin) do { long long r1, r2; int b1, s1, e1; unsigned o1; \
    RESET(); r1 = (long long)(call); b1 = buf; s1 = sink; o1 = order; e1 = errors; \
    RESET(); r2 = (long long)(twin); \
    check(#call, i, r1, r2); check(#call " order", i, o1, order); check(#call " errors", i, e1, errors); \
    check(#call " buf", i, b1, buf); check(#call " sink", i, s1, sink); } while (0)
int main(void) {
  for (int i = 0; i < 12; i++) {
    int b0 = (i & 1) ? 90 : 0;
    fail_at = i / 2;
    RUN(F(int, send)(&buf, 3, 4), s_send(&buf, 3, 4));
    RUN((F(void, store)(&buf, 5), 0), (s_store(&buf, 5), 0));
    RUN((F(void, commit)(&buf, 7), 0), (s_commit(&buf, 7), 0));
  }
  return bad != 0;
}
"#;

/// Each image, and for the functions the default re-spells there the text printed
/// with `condfold noreturn` and with the default.
const CHAIN_IMAGES: &[(&str, &[(&str, &str, &str)])] = &[
    (
        "chainfold_gcc_O2_x86_64",
        &[
            ("store", "  if (!v1) {\n    v1 = put(a0,(int)a1 * 2);", "  if ((!v1) && (v1 = put(a0,(int)a1 * 2), !v1)) {"),
            ("commit", "  if (!v1) {\n    order = 1;", "  if ((!v1) && (order = 1, v1 = put(a0,(int)a1 + 3), !v1)) {"),
        ],
    ),
    ("chainfold_gcc_O0_x86_64", &[("send", "      v1 = put(a0,a1 + a2);", "  if ((")]),
];

#[test]
fn a_chain_into_an_ordinary_block_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let mut reference = CHAIN_SOURCE.to_string();
    for name in CHAIN_FUNCS {
        reference = reference.replace(&format!(" {name}("), &format!(" s_{name}("));
    }
    let funcs = CHAIN_FUNCS.join(",");
    for &(image, changed) in CHAIN_IMAGES {
        let path = common::fixture(image);
        for opt in ["noreturn", "default"] {
            let mut args = vec!["decompile-all", path.as_str(), "--functions", funcs.as_str()];
            if opt == "noreturn" {
                args.extend(["--option", "condfold", "noreturn"]);
            }
            let (text, err, rc) = common::run_kuna(&args);
            assert_eq!(rc, 0, "{image} condfold {opt}: {err}");
            for &(name, old, new) in changed {
                let body = function(&text, name);
                let unoptimized = image.contains("_O0_");
                let (want, not) = if opt == "noreturn" || unoptimized { (old, new) } else { (new, old) };
                assert!(body.contains(want) && !body.contains(not), "{image} {name} condfold {opt}:\n{body}");
            }
            let program = format!("{CHAIN_PRELUDE}{reference}\n{text}\n{CHAIN_MAIN}");
            for cc in &compilers {
                for level in ["-O0", "-O2"] {
                    let src = common::scratch_file(&format!("chainfold-{image}-{opt}-{cc}{level}"), "c");
                    let exe = src.with_extension("exe");
                    std::fs::write(&src, &program).unwrap();
                    let out = Command::new(cc)
                        .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                        .args(common::CC_GCC15_DEMOTE)
                        .capped_output()
                        .expect("spawn the C compiler");
                    assert!(
                        out.status.success(),
                        "{cc} {level} rejected the printed C ({image}, condfold {opt}):\n{}\n{text}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                    let run = Command::new(&exe).capped_output().expect("run the round trip");
                    assert!(
                        run.status.success(),
                        "{image} printed with condfold {opt} and built by {cc} {level} behaves differently:\n{}\n{text}",
                        String::from_utf8_lossy(&run.stdout)
                    );
                }
            }
        }
    }
}

const O0FOLD_SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/o0fold.c");

const O0FOLD_FUNCS: &[&str] = &["show", "add"];

/// `printf` and `strdup` go through counting stand-ins: `printf` folds its
/// format and arguments into `col`, `strdup` fails at call `fail_k` (never for 0).
const O0FOLD_PRELUDE: &str = r#"#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdarg.h>
#define O0FOLD_NO_MAIN
static int fail_k, dups, frees;
static int fake_printf(const char *f, ...) {
  va_list ap; int h = (int)strlen(f), n = 0;
  va_start(ap, f);
  for (const char *p = f; (p = strchr(p, '%')) != 0; p++) h = h * 31 + va_arg(ap, int) + ++n;
  va_end(ap);
  return h;
}
static char *fake_strdup(const char *s) { return ++dups == fail_k ? 0 : strdup(s); }
static void fake_free(void *p) { frees++; free(p); }
#define printf(...) fake_printf(__VA_ARGS__)
#define strdup(s) fake_strdup(s)
#define free(p) fake_free(p)
"#;

const O0FOLD_MAIN: &str = r#"
#undef printf
#define F(ret, f) ((ret (*)())(void (*)())f)
static int bad;
static void check(const char *what, int i, long long got, long long want) {
  if (got != want) { printf("%s [%d]: %llx, want %llx\n", what, i, got, want); bad++; }
}
static long long shape(void) {
  if (!entries) return -1;
  return (entries->user != 0) | (entries->file != 0) << 1 | (entries->tab != 0) << 2 | (long long)(entries->next != 0) << 3;
}
int main(void) {
  for (int i = 0; i < 24; i++) {
    struct meter m = { i % 4, (i / 4) % 3 };
    int fancy = i >= 12, c1;
    col = 5; F(void, show)(&m, fancy); c1 = col;
    col = 5; s_show(&m, fancy);
    check("show", i, c1, col);
  }
  for (int i = 0; i < 32; i++) {
    const char *u = (i & 1) ? "u" : 0, *f = (i & 2) ? "f" : 0, *t = (i & 4) ? "t" : 0;
    long long s1; int d1, f1;
    fail_k = i / 8;
    entries = 0; dups = frees = 0; F(void, add)(u, f, t); s1 = shape(); d1 = dups; f1 = frees;
    entries = 0; dups = frees = 0; s_add(u, f, t);
    check("add", i, s1, shape()); check("add strdups", i, d1, dups); check("add frees", i, f1, frees);
  }
  return bad != 0;
}
"#;

/// The text printed with `condfold noreturn` and with the default.
const O0FOLD_CHANGED: &[(&str, &str, &str)] = &[
    ("show", "    if (v1 != get_out(a0)) {", "  if ((get_in(a0)) && (v1 = get_in(a0), v1 != get_out(a0))) {"),
    ("add", "      if (!p[2]) goto label_", "strdup(a0), !*p"),
];

#[test]
fn an_unoptimized_chain_folds_only_to_remove_an_unwritten_goto_and_round_trips() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let mut reference = O0FOLD_SOURCE.to_string();
    for name in O0FOLD_FUNCS {
        reference = reference.replace(&format!(" {name}("), &format!(" s_{name}("));
    }
    let funcs = O0FOLD_FUNCS.join(",");
    let image = "o0fold_gcc_O0_x86_64";
    let path = common::fixture(image);
    for opt in ["noreturn", "default"] {
        let mut args = vec!["decompile-all", path.as_str(), "--functions", funcs.as_str()];
        if opt == "noreturn" {
            args.extend(["--option", "condfold", "noreturn"]);
        }
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "{image} condfold {opt}: {err}");
        for &(name, old, new) in O0FOLD_CHANGED {
            let body = function(&text, name);
            let (want, not) = if opt == "noreturn" || name == "add" { (old, new) } else { (new, old) };
            assert!(body.contains(want) && !body.contains(not), "{image} {name} condfold {opt}:\n{body}");
        }
        let program = format!("{O0FOLD_PRELUDE}{reference}\n{text}\n{O0FOLD_MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("o0fold-{opt}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C ({image}, condfold {opt}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "{image} printed with condfold {opt} and built by {cc} {level} behaves differently:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
