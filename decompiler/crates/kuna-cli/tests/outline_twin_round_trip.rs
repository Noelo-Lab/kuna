//! `--option outline twin` prints one call where a region repeats its twin.
//! The sites a call cannot stand for keep their bodies and say why, a `--jobs 4`
//! run prints the same, and the printed C, compiled beside the fixture source
//! under gcc and clang at -O0 and -O2, leaves the same results and the same
//! memory as the source does.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const CALLS: &str = include_str!("../../kuna-analysis/tests/fixtures/outlinecall.c");
const TWIN: &str = include_str!("../../kuna-analysis/tests/fixtures/outlinetwin.c");

const HELPERS: &[&str] = &["sum_log", "fill", "low_byte", "wide"];
/// Each site and the helper its copy repeats.
const SITES: &[(&str, &str)] = &[
    ("call_sum", "sum_log"), ("fill_mul", "fill"), ("byte_add", "low_byte"), ("byte_pick", "low_byte"),
    ("wide_mul", "wide"),
];

/// Each copy that stays, the helper it repeats and why.
const KEPT: &[(&str, &str, &str)] = &[
    ("fill_keep", "fill", "the twin does not return"),
    ("red_zone", "low_byte", "below the stack pointer"),
    ("mid_store", "cells", "belongs between two of its instructions"),
];

/// Runs each printed function and its source twin from the same state.
const CALL_MAIN: &str = r#"
struct state { int total, other; long seen, r; unsigned char p[16]; };
static unsigned char P[16];
#define CHECK(f, call, want) do { struct state s[2]; memset(s, 0, sizeof s); \
  for (int k = 0; k < 2; k++) { \
    total = x - 3; other = y; seen = z; \
    for (int i = 0; i < 16; i++) P[i] = (unsigned char)(x * i + y); \
    s[k].r = k ? (want) : (call); \
    s[k].total = total; s[k].other = other; s[k].seen = seen; \
    memcpy(s[k].p, P, sizeof P); } \
  if (memcmp(&s[0], &s[1], sizeof s[0])) { printf("%s(%d, %d, %ld) differs\n", f, x, y, z); bad++; } } while (0)
int main(void) {
  static const int v[] = { 0, 1, -1, 5, 64, 200, 1000, -77, 2147483647, (-2147483647 - 1) };
  int bad = 0;
  for (int i = 0; i < 10; i++)
    for (int j = 0; j < 10; j++) {
      int x = v[i], y = v[j];
      long z = (long)x * 4294967299L + y;
      CHECK("call_sum", call_sum(x, y, 3), s_call_sum(x, y, 3));
      CHECK("fill_mul", fill_mul((void *)P, x & 15, y, x), s_fill_mul(P, x & 15, y, x));
      CHECK("fill_keep", fill_keep((void *)P, y & 15, x), s_fill_keep(P, y & 15, x));
      CHECK("red_zone", red_zone(x, y), s_red_zone(x, y));
      CHECK("byte_add", byte_add(x, y), s_byte_add(x, y));
      CHECK("byte_pick", byte_pick(x, y, i), s_byte_pick(x, y, i));
      CHECK("wide_mul", wide_mul(x, z, y), s_wide_mul(x, z, y));
    }
  for (int alias = 0; alias < 3; alias++) {
    int m[2][3] = { { 5, 70, 900 }, { 5, 70, 900 } };
    int r = mid_store((void *)m[0], (void *)&m[0][1], 0, 0, (void *)&m[0][alias]);
    int w = s_mid_store(m[1], &m[1][1], 0, 0, &m[1][alias]);
    if (r != w || memcmp(m[0], m[1], sizeof m[0])) printf("mid_store %d differs\n", alias), bad++;
  }
  return bad != 0;
}
"#;

const TWIN_SITES: &[&str] = &["site_a", "site_b", "site_c", "site_d"];

const TWIN_MAIN: &str = r#"
static int log_[8], n_;
static int record(int a, int b, int c) { log_[n_++ & 7] = a * 3 + b * 5 + c * 7; return a; }
int main(void) {
  int bad = 0;
  mixer = record;
  for (int x = -40; x < 60; x += 7)
    for (int y = -30; y < 50; y += 11) {
      int a[4] = { x, y, x * y, 9 }, d[2][8];
      struct rec r = { x, y, 20, 0 }, s = r;
      site_b((void *)&r);
      s_site_b(&s);
      bad += site_a(x, y, 20) != s_site_a(x, y, 20) || r.out != s.out;
      bad += site_c(a, 4, y, 33) != s_site_c(a, 4, y, 33);
      memset(log_, n_ = 0, sizeof log_), site_d(x, y), memcpy(d[0], log_, sizeof log_);
      memset(log_, n_ = 0, sizeof log_), s_site_d(x, y), memcpy(d[1], log_, sizeof log_);
      bad += memcmp(d[0], d[1], sizeof log_) != 0;
    }
  if (bad) printf("%d differ\n", bad);
  return bad != 0;
}
"#;

fn printed(fixture: &str, functions: &[&str], jobs: &str) -> String {
    let path = common::fixture(fixture);
    let (text, err, rc) = common::run_kuna(&[
        "decompile-all", &path, "--functions", &functions.join(","), "--jobs", jobs,
        "--option", "protoorder", "off", "--option", "structsynth", "off", "--option", "outline", "twin",
    ]);
    assert_eq!(rc, 0, "{err}");
    text
}

/// The printed function `name`, from its header comment to the next.
fn function<'a>(text: &'a str, name: &str) -> &'a str {
    let start = text.find(&format!("// Function: {name} @")).unwrap_or_else(|| panic!("no {name}:\n{text}"));
    let rest = &text[start + 1..];
    &text[start..start + 1 + rest.find("// Function:").unwrap_or(rest.len())]
}

/// Compile the source, its functions `names` renamed `s_<name>`, beside the
/// printed `text`, and run `main`.
fn round_trip(tag: &str, source: &str, names: &[&str], text: &str, main: &str) {
    let mut reference = source.to_string();
    for name in names {
        for lead in [" ", "(", "= "] {
            reference = reference.replace(&format!("{lead}{name}("), &format!("{lead}s_{name}("));
        }
        reference = reference.replace(&format!("= {name};"), &format!("= s_{name};"));
        reference = reference.replace(&format!("(\"{name}\""), &format!("(\"s_{name}\""));
    }
    let program = format!("#include <stdio.h>\n#include <string.h>\n#include <stdbool.h>\n{reference}\n{text}\n{main}");
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    for cc in compilers {
        for level in ["-O0", "-O2"] {
            let src = common::scratch_file(&format!("{tag}-{cc}{level}"), "c");
            let exe = src.with_extension("exe");
            std::fs::write(&src, &program).unwrap();
            let out = Command::new(cc)
                .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", "-DOUTLINECALL_NO_MAIN"])
                .args([level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
                .args(common::CC_GCC15_DEMOTE)
                .capped_output()
                .expect("spawn the C compiler");
            assert!(out.status.success(), "{cc} {level} rejected the printed C:\n{}\n{text}", String::from_utf8_lossy(&out.stderr));
            let run = Command::new(&exe).capped_output().expect("run the round trip");
            assert!(
                run.status.success(),
                "the printed C built by {cc} {level} computes a different value:\n{}\n{text}",
                String::from_utf8_lossy(&run.stdout)
            );
        }
    }
}

#[test]
fn inline_copies_print_as_calls_that_do_the_same() {
    let sites = SITES.iter().map(|(site, _)| *site);
    let all: Vec<&str> = HELPERS.iter().copied().chain(sites).chain(KEPT.iter().map(|(site, ..)| *site)).chain(["cells"]).collect();
    let text = printed("outlinecall_gcc_O2_x86_64", &all, "1");
    for (site, helper) in SITES {
        let body = function(&text, site);
        assert!(body.contains(&format!("is now the call to {helper} at 0x")) && body.matches(&format!("{helper}(")).count() == 1, "{site}:\n{body}");
    }
    for (site, helper, why) in KEPT {
        let body = function(&text, site);
        assert!(body.contains(&format!("repeats {helper} at")) && body.contains(why) && !body.contains(&format!("{helper}(")), "{site}:\n{body}");
    }
    round_trip("outlinecall", CALLS, &all, &text, CALL_MAIN);
}

#[test]
fn the_report_fixture_s_four_sites_print_as_calls() {
    let all: Vec<&str> = ["clamp_mix"].iter().chain(TWIN_SITES).copied().collect();
    let text = printed("outlinetwin_gcc_O2_x86_64", &all, "1");
    for site in TWIN_SITES {
        assert!(function(&text, site).contains("clamp_mix("), "{site}:\n{text}");
    }
    assert_eq!(printed("outlinetwin_gcc_O2_x86_64", &all, "4"), text);
    // One function asked for alone goes through the console's own load.
    let (alone, err, _) = common::run_kuna(&["decompile", &common::fixture("outlinetwin_gcc_O2_x86_64"), "site_a", "--option", "outline", "twin"]);
    assert!(alone.contains("return clamp_mix(a0,a1,a2) * 3;") && alone.contains("is now the call to clamp_mix"), "{alone}{err}");
    let source = TWIN.split("int main(").next().unwrap();
    round_trip("outlinetwin", source, &all, &text, TWIN_MAIN);
}

/// Copies a call would print wrongly, the function of each and why it stays.
const WRONG: &[(&str, &str)] = &[
    ("stacked_other", "the twin passes an argument on the stack"),
    ("handed_other", "which the copy sets and the twin does not"),
    ("pair_zero", "its function does not return its value in one register"),
    ("one_param", "with the call, the type of its parameter 1 would change"),
];

#[test]
fn a_copy_whose_call_would_print_otherwise_stays() {
    let path = common::fixture("outlineargs_gcc_O1_x86_64.so");
    let names = WRONG.iter().map(|(site, _)| *site).chain(["handed_same"]).collect::<Vec<_>>().join(",");
    let run = |spec: &str| {
        let (text, err, rc) = common::run_kuna(&["decompile-all", &path, "--functions", &names, "--option", "outline", spec]);
        assert_eq!(rc, 0, "{err}");
        text
    };
    let (off, on) = (run("off"), run("twin:10:60"));
    for (site, why) in WRONG {
        let (off, on) = (function(&off, site), function(&on, site));
        assert!(on.contains("but stays: ") && on.contains(why), "{site}:\n{on}");
        let header = on.find(" // warn: outline twin").expect("a header");
        let end = header + on[header..].find('\n').expect("a line");
        assert_eq!(format!("{}{}", &on[..header], &on[end..]), off, "{site}");
    }
    // What neither side sets for the callee is no argument of either.
    let same = function(&on, "handed_same");
    assert!(same.contains("is now the call to handed at 0x1144 (") && same.contains("= handed(a0);"), "{same}");
}
