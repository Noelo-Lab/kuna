//! (kuna `guardfold`) A guard whose limit test first computes its operand,
//! folded into the guard before it that returns the same value.  The image is
//! printed with `guardfold off` and with the default, `prime` must print the
//! form each value gives and `pick` its two guards either way, and the printed
//! C is compiled beside the fixture source (functions renamed `s_<name>`)
//! under gcc and clang at -O0 and -O2: every printed function must return what
//! the source returns and leave its structure as the source does.  Rust and Go
//! output, which have no comma operand, must be what `guardfold off` prints.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/guardfold.c");

const FUNCS: &[&str] = &["prime", "pick"];

/// The fixture's structs as the printed C names them.
const PRELUDE: &str = "#include <stdio.h>\n#define GUARDFOLD_NO_MAIN\n\
typedef struct { unsigned long field_0x0; int field_0x8; } struct_0;\n\
typedef struct { unsigned char field_0x0; long field_0x8; } struct_1;\n";

/// Calls each printed function and its source twin from the same state and
/// compares what each returns and leaves behind.  The printed functions read
/// the source's `struct state` and `struct config` as `struct_0` and
/// `struct_1`, so the harness builds with `-fno-strict-aliasing`: gcc 13+
/// inlines `prime` at -O2 and otherwise drops its stores and reads 0.
const MAIN: &str = r#"
#define F(ret, f) ((ret (*)())(void (*)())f)
static int bad;
static void check(const char *what, int i, long long got, long long want) {
  if (got != want) { printf("%s [%d]: %llx, want %llx\n", what, i, got, want); bad++; }
}
int main(void) {
  for (int i = -2; i < 40; i++) {
    for (unsigned b0 = 0; b0 < 34; b0 += 3) {
      struct state s1 = { 0x55, b0 }, s2 = { 0x55, b0 };
      check("prime", i, F(int, prime)(&s1, i, 0x1234567), s_prime(&s2, i, 0x1234567));
      check("prime hold", i, (long long)s1.hold, (long long)s2.hold);
      check("prime bits", i, s1.bits, s2.bits);
    }
    struct iface i1[3] = { { 3, 0 }, { 1, 0 }, { 7, 0 } }, i2[3] = { { 3, 0 }, { 1, 0 }, { 7, 0 } };
    struct config c1 = { 3, i1 }, c2 = { 3, i2 };
    unsigned k = (unsigned)(i < 0 ? 0 : i) % 5;
    check("pick", i, F(int, pick)(&c1, k, (unsigned char)(i % 4)), s_pick(&c2, k, (unsigned char)(i % 4)));
    check("pick count", i, c1.count, c2.count);
    check("pick entry", i, c1.items - i1, c2.items - i2);
    for (int j = 0; j < 3; j++)
      check("pick items", i, i1[j].num * 256 + i1[j].alt, i2[j].num * 256 + i2[j].alt);
  }
  return bad != 0;
}
"#;

/// prime's limit tests as printed with `off` and with the default.
const PRIME: (&str, &str) = (
    "  if (0x11 <= a1)\n    return -2;\n  v2 = a0->field_0x8;\n  v1 = a1 + v2;\n  if (0x21 <= v1)\n    return -2;",
    "  if ((0x11 <= a1) || (v2 = a0->field_0x8, v1 = a1 + v2, 0x21 <= v1))\n    return -2;",
);

/// pick's two guards, the same with either value.
const PICK: &str = "  if (v2 <= a1)\n    return -1;\n  v1 = (unsigned char *)(a0->field_0x8 + a1 * 2UL);\n  if (*v1 <= a2)\n    return -1;";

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
fn a_folded_limit_guard_round_trips_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let reference = reference();
    let funcs = FUNCS.join(",");
    let path = common::fixture("guardfold_gcc_O2_x86_64");
    for opt in ["off", "on"] {
        let args = ["decompile-all", path.as_str(), "--functions", funcs.as_str(), "--option", "guardfold", opt];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "guardfold {opt}: {err}");
        let body = function(&text, "prime");
        let (want, not) = if opt == "on" { (PRIME.1, PRIME.0) } else { (PRIME.0, PRIME.1) };
        assert!(body.contains(want) && !body.contains(not), "prime guardfold {opt}:\n{body}");
        assert!(function(&text, "pick").contains(PICK), "pick guardfold {opt}:\n{text}");
        let program = format!("{PRELUDE}{reference}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("guardfold-{opt}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (guardfold {opt}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "the image printed with guardfold {opt} and built by {cc} {level} computes a different value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}

/// Rust and Go have no comma operand, so their output keeps the two guards:
/// the same bytes `guardfold off` prints.
#[test]
fn output_without_a_comma_operand_keeps_the_two_guards() {
    let path = common::fixture("guardfold_gcc_O2_x86_64");
    for lang in ["rust", "go"] {
        let on = ["decompile-all", path.as_str(), "--functions", "prime,pick", "--language", lang];
        let off = [&on[..], &["--option", "guardfold", "off"]].concat();
        let (text, err, rc) = common::run_kuna(&on);
        assert_eq!(rc, 0, "--language {lang}: {err}");
        let (want, err, rc) = common::run_kuna(&off);
        assert_eq!(rc, 0, "--language {lang} guardfold off: {err}");
        assert_eq!(text, want, "--language {lang} must print what guardfold off prints");
    }
}
