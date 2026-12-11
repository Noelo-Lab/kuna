//! (kuna `stdiomacro`) glibc's inlined `putc_unlocked` / `getc_unlocked` fast
//! paths print as the call. The gcc -O2 image is printed under both values; the
//! lines each value prints must appear, and the default's C is compiled beside
//! the fixture source (functions renamed `s_<name>`) under gcc and clang at -O0
//! and -O2. Each printed function then runs against its source twin on memory
//! streams with the default buffer and with 1-, 2- and 3-byte buffers (so both
//! the buffered store and the `__overflow`/`__uflow` call run), and on a stream
//! that cannot be written: it must return the same value, write the same bytes
//! and leave the same globals.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

const SOURCE: &str = include_str!("../../kuna-analysis/tests/fixtures/stdiomacro.c");

/// The functions whose diamonds fold; `count_lines` keeps its loop-carried
/// buffer pointer and is only checked for its spelling.
const FUNCS: &[&str] =
    &["sep_puts", "put_nl", "put_checked", "put_spaces", "put_str", "first_nonblank", "echo_byte", "indent_to"];

const PRELUDE: &str = "#define _GNU_SOURCE\n#define STDIOMACRO_NO_MAIN\n#include <stdio.h>\n#include <string.h>\n";

/// Runs each printed function and its source twin on fresh streams and compares
/// the result, the bytes written and the globals.
const MAIN: &str = r#"
static int bad;
static const char INPUT[] = "  ab\n\ncd \n";
#define CASE(name, expr_s, expr_k) do { \
    for (int bs = 0; bs <= 3; bs++) \
      for (int ro = 0; ro <= 1; ro++) { \
        long r[2], g[2][3]; char o[2][64]; \
        for (int k = 0; k < 2; k++) { \
          char ib[4], ob[4]; \
          printed = bs & 1; column = bs; lines = 0; \
          memset(o[k], 0, sizeof o[k]); \
          FILE *in = fmemopen((void *)INPUT, strlen(INPUT), "r"); \
          FILE *out = ro ? fmemopen((void *)INPUT, strlen(INPUT), "r") : fmemopen(o[k], sizeof o[k] - 1, "w"); \
          if (bs) { setvbuf(in, ib, _IOFBF, bs); setvbuf(out, ob, _IOFBF, bs); } \
          stdin = in; stdout = out; \
          r[k] = k ? (long)(expr_k) : (long)(expr_s); \
          g[k][0] = printed; g[k][1] = column; g[k][2] = lines; \
          stdin = real_in; stdout = real_out; \
          fclose(in); fclose(out); \
        } \
        if (r[0] != r[1] || memcmp(o[0], o[1], sizeof o[0]) || memcmp(g[0], g[1], sizeof g[0])) { \
          printf("%s(buffer %d%s): %ld \"%s\", want %ld \"%s\"\n", name, bs, ro ? ", read-only" : "", r[1], o[1], r[0], o[0]); \
          bad++; \
        } \
      } \
  } while (0)
int main(void) {
  FILE *real_in = stdin, *real_out = stdout;
  CASE("sep_puts", (s_sep_puts("ab"), 0), (sep_puts("ab"), 0));
  CASE("put_nl", (s_put_nl(out), 0), (put_nl(out), 0));
  CASE("put_checked", s_put_checked('q', out), put_checked('q', out));
  CASE("put_checked", s_put_checked(0x1e9, out), put_checked(0x1e9, out));
  CASE("put_spaces", (s_put_spaces(5, out), 0), (put_spaces(5, out), 0));
  CASE("put_str", (s_put_str((const unsigned char *)"x\xe9y", out), 0), (put_str((unsigned char *)"x\xe9y", out), 0));
  CASE("first_nonblank", s_first_nonblank(), first_nonblank());
  CASE("echo_byte", s_echo_byte(in, out) + 1000 * s_echo_byte(in, out), echo_byte(in, out) + 1000 * echo_byte(in, out));
  CASE("indent_to", (s_indent_to(6), 0), (indent_to(6), 0));
  return bad != 0;
}
"#;

/// The values that print each line of a function.
const SPELLED: &[(&[&str], &str, &str)] = &[
    (&["on"], "sep_puts", "    putchar_unlocked(0x20);"),
    (&["off"], "sep_puts", "      __overflow(stdout,0x20);"),
    (&["on"], "put_nl", "  putc_unlocked(10,a0); // tail-call"),
    (&["on"], "put_checked", "  if (putc_unlocked((unsigned int)a0,a1) != -1)"),
    (&["off"], "put_checked", "  if (__overflow(a1,(unsigned int)a0) == -1)"),
    (&["on"], "put_spaces", "    putc_unlocked(0x20,a1);"),
    (&["on"], "first_nonblank", "    v1 = getchar_unlocked();"),
    (&["on"], "echo_byte", "  v1 = getc_unlocked(a0);"),
    (&["on"], "indent_to", "    putchar_unlocked(0x20);"),
    (&["on", "off"], "count_lines", "      v1 = __uflow(a0);"),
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
    for name in FUNCS.iter().chain(["count_lines"].iter()) {
        src = src.replace(&format!(" {name}("), &format!(" s_{name}("));
    }
    src
}

#[test]
fn stdio_fast_paths_round_trip_through_the_printed_c() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let path = common::fixture("stdiomacro_gcc_O2_x86_64");
    let spelled = format!("{},count_lines", FUNCS.join(","));
    for value in ["off", "on"] {
        let args = ["decompile-all", path.as_str(), "--functions", spelled.as_str(), "--option", "stdiomacro", value];
        let (text, err, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "stdiomacro {value}: {err}");
        for &(values, name, line) in SPELLED {
            let body = function(&text, name);
            assert_eq!(body.contains(line), values.contains(&value), "{name} stdiomacro {value}, {line:?}:\n{body}");
        }
    }
    // The default's C, without count_lines, whose kept diamond reads FILE fields
    // by offset.
    let funcs = FUNCS.join(",");
    let (text, err, rc) = common::run_kuna(&["decompile-all", path.as_str(), "--functions", funcs.as_str()]);
    assert_eq!(rc, 0, "stdiomacro default: {err}");
    let program = format!("{PRELUDE}{}\n{text}\n{MAIN}", reference());
    for cc in &compilers {
        for level in ["-O0", "-O2"] {
            let src = common::scratch_file(&format!("stdiomacro-{cc}{level}"), "c");
            let exe = src.with_extension("exe");
            std::fs::write(&src, &program).unwrap();
            let out = Command::new(cc)
                .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", level, "-o", exe.to_str().unwrap(), src.to_str().unwrap()])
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
                "the image printed with stdiomacro on and built by {cc} {level} writes, reads or returns \
                 something else:\n{}\n{text}",
                String::from_utf8_lossy(&run.stdout)
            );
        }
    }
}
