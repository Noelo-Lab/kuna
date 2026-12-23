//! (kuna `stringcalls`) A string or memory routine expanded inline in an image
//! of the Windows compiler model prints as the library call. The functions of
//! `stringcalls_pe_x86_64.exe`, hand-written in the shapes MSVC emits, are
//! printed with the option off and by default, and each printout is compiled
//! under gcc and clang at -O0 and -O2 beside a `main` that states what each
//! function computes, so a call must write the same bytes and return the same
//! value as the instructions did.
use crate::common;
use common::process;
use std::process::Command;
use crate::common::process::Capped;

/// Each function and the calls its body makes by default. The last three are
/// near misses, whose loops stay.
///
/// What each computes is checked in both passes, but for the four copies into a
/// local made by a loop, checked by default only: with the option off the loop
/// reaches the local from the other string's address, `a0[&v3[-a0]] = v1`, or
/// from a variable below it, which a C compiler need not let it.
const FUNCS: &[(&str, &[&str])] = &[
    ("text_len", &["strlen("]),
    ("text_span", &["strlen("]),
    ("wide_len", &["wcslen("]),
    ("is_four", &["strlen("]),
    ("order", &["strcmp("]),
    ("either", &["strcmp(a0,a1)", "strcmp(a0,a2)"]),
    ("below", &["strcmp("]),
    ("assign", &["strcpy("]),
    ("assign_end", &["strcpy(", "strlen("]),
    ("assign_wide", &["wcscpy("]),
    ("assign_words", &["strcpy(a0,a1)"]),
    ("append", &["strcat(a0,a1)"]),
    ("local_assign", &["strcpy("]),
    ("local_join", &["strcpy(", "strcat("]),
    ("local_suffix", &["strcpy(v1,a0)", "strcat(v1,\"\\\\kern.dll\")"]),
    ("local_up", &["strcpy(v1,a0)", "strcpy(v2,v1)"]),
    ("local_down", &["strcpy(v1,a0)", "strcpy(v2,v1)"]),
    ("copy_block", &["memcpy(a0,a1,a2)"]),
    ("clear_block", &["memset(a0,0,a1)"]),
    ("set_name", &["strcpy(a0,\"NOTEPAD.EXE\")"]),
    ("is_option", &["strcmp(a0,\"-x\")"]),
    ("same_block", &["memcmp(a0,a1,0x10)"]),
    ("difference", &[]),
    ("same_count", &[]),
    ("drop_first", &[]),
];

const PRELUDE: &str = r#"
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#define builtin_memcpy memcpy
#define builtin_memset memset
#define builtin_memcmp memcmp
#define builtin_strncpy memcpy
/* The image's wide characters have two bytes. */
typedef unsigned short wide;
#define wchar_t wide
static unsigned long wide_length(const wide *s) { unsigned long n = 0; while (s[n]) n++; return n; }
static wide *wide_copy(wide *d, const wide *s) { wide *r = d; while ((*d++ = *s++)); return r; }
#define wcslen wide_length
#define wcscpy wide_copy
int hash();
"#;

const MAIN: &str = r#"
#define F(ret, f) ((ret (*)())(void (*)())f)
#define CHECK(got, want) do { long long g_ = (long long)(got), w_ = (long long)(want); if (g_ != w_) { \
    printf("%s [%s] [%s]: %llx, want %llx\n", #got, x, y, g_, w_); bad++; } } while (0)
static const char *TEXT[] = {"", "-", "-x", "-xy", "a", "ab", "abc", "abcd", "abce", "abcde", "\x80", "ab\xff", "abcdefgh"};
#define TEXTS (sizeof TEXT / sizeof TEXT[0])
static int value(const char *s) { unsigned r = 7; while (*s) r = r * 31 + (unsigned char)*s++; return (int)r; }
int main(void) {
  int bad = 0;
  for (unsigned n = 0; n < TEXTS * TEXTS; n++) {
    const char *x = TEXT[n / TEXTS], *y = TEXT[n % TEXTS];
    unsigned long lx = strlen(x), ly = strlen(y);
    int c = strcmp(x, y), same = !c, less = c < 0;
    char a[64], b[64];
    wide wx[16], wa[16], wb[16];
    for (unsigned i = 0; i <= lx; i++) wx[i] = (wide)(x[i] ? x[i] + 0x100 : 0);
    CHECK(F(unsigned long, text_len)(x), lx);
    CHECK(F(unsigned long, text_span)(x), lx);
    CHECK(F(unsigned long, wide_len)(wx), lx);
    CHECK(F(bool, is_four)(x), lx == 4);
    /* Microsoft's strcmp returns -1, 0 or 1, the host's any value of the sign. */
    CHECK((F(int, order)(x, y) > 0) - (F(int, order)(x, y) < 0), same ? 0 : less ? -1 : 1);
    CHECK(F(int, either)(x, "abc", y) & 0xff, same || !strcmp(x, "abc"));
    CHECK(F(unsigned char, below)(x, y), less);
    CHECK(F(bool, is_option)(x), !strcmp(x, "-x"));
#define COPIES(call, want) do { memset(a, 0x5a, sizeof a); memset(b, 0x5a, sizeof b); strcpy(a, x); strcpy(b, x); \
    call; want; CHECK(memcmp(a, b, sizeof a), 0); } while (0)
    COPIES(F(void, assign)(a + 1, y), strcpy(b + 1, y));
    COPIES(CHECK(F(char *, assign_end)(a, y) - a, ly), strcpy(b, y));
    COPIES(F(void, assign_words)(a + 3, y), strcpy(b + 3, y));
    COPIES(F(void, append)(a, y), strcat(b, y));
    COPIES(F(void, set_name)(a + 2), strcpy(b + 2, "NOTEPAD.EXE"));
    if (lx) COPIES(F(void, drop_first)(a), memmove(b, b + 1, lx));
    COPIES(F(void, copy_block)(a + 9, b, ly), memcpy(b + 9, x, 0); memcpy(b + 9, b, ly));
    COPIES(F(void, clear_block)(a + 1, ly), memset(b + 1, 0, ly));
    memset(wa, 0x5a, sizeof wa); memset(wb, 0x5a, sizeof wb);
    F(void, assign_wide)(wa, wx); memcpy(wb, wx, 2 * lx + 2);
    CHECK(memcmp(wa, wb, sizeof wa), 0);
    int out = 0, at = 0;
    strcpy(a, x); strcat(a, y);
    F(void, local_join)(x, y, &out);
    CHECK(out, value(a));
#ifdef CALLS
    CHECK(F(int, local_assign)(x), value(x));
    strcpy(b, x); strcat(b, "\\kern.dll");
    F(void, local_suffix)(x, &out);
    CHECK(out, value(b));
    F(void, local_up)(x, &out);
    CHECK(out, value(x));
    out = 0;
    F(void, local_down)(x, &out);
    CHECK(out, value(x));
#endif
    while (x[at] && x[at] == y[at]) at++;
    F(void, difference)(x, y, &out);
    CHECK(out, (unsigned char)x[at] - (unsigned char)y[at]);
    F(void, same_count)(x, y, &out);
    CHECK(out, same ? at + 1 : at);
    char joined[64];
    memset(joined, 0, sizeof joined); memset(b, 0, sizeof b);
    strcpy(joined, x); strcat(joined, y); strcpy(b, x); strcat(b, n & 1 ? "q" : y);
    CHECK(F(bool, same_block)(joined, b), !memcmp(joined, b, 16));
  }
  return bad != 0;
}
"#;

/// The printed function `name`, from its header comment to the next.
fn function<'a>(text: &'a str, name: &str) -> &'a str {
    let start = text.find(&format!("// Function: {name} @")).unwrap_or_else(|| panic!("no {name}:\n{text}"));
    let rest = &text[start + 1..];
    &text[start..start + 1 + rest.find("// Function:").unwrap_or(rest.len())]
}

#[test]
fn inlined_string_routines_round_trip_through_the_printed_calls() {
    let compilers: Vec<_> = ["gcc", "clang"]
        .into_iter()
        .filter(|cc| process::optional_output(Command::new(cc).arg("--version")).is_some())
        .collect();
    assert!(!compilers.is_empty(), "the round trip requires a C compiler");
    let path = common::fixture("stringcalls_pe_x86_64.exe");
    for opt in ["off", "auto"] {
        let (text, err, rc) = common::run_kuna(&["decompile-all", path.as_str(), "--option", "stringcalls", opt]);
        assert_eq!(rc, 0, "stringcalls {opt}: {err}");
        for (name, calls) in FUNCS {
            let body = function(&text, name);
            if opt == "off" {
                assert!(!["strcpy(", "strcat(", "strcmp(", " memcpy("].iter().any(|c| body.contains(c)), "{name} off:\n{body}");
                continue;
            }
            assert!(calls.iter().all(|c| body.contains(c)), "{name}:\n{body}");
            let looped = body.contains("while (");
            assert!(looped == calls.is_empty() && !body.contains("builtin_"), "{name}:\n{body}");
        }
        let calls = if opt == "off" { "" } else { "#define CALLS\n" };
        let program = format!("{calls}{PRELUDE}\n{text}\n{MAIN}");
        for cc in &compilers {
            for level in ["-O0", "-O2"] {
                let src = common::scratch_file(&format!("stringcalls-{opt}-{cc}{level}"), "c");
                let exe = src.with_extension("exe");
                std::fs::write(&src, &program).unwrap();
                let out = Command::new(cc)
                    .args(["-std=gnu11", "-w", "-fwrapv", "-fno-strict-aliasing", level, "-o"])
                    .args([exe.to_str().unwrap(), src.to_str().unwrap()])
                    .args(common::CC_GCC15_DEMOTE)
                    .capped_output()
                    .expect("spawn the C compiler");
                assert!(
                    out.status.success(),
                    "{cc} {level} rejected the printed C (stringcalls {opt}):\n{}\n{text}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let run = Command::new(&exe).capped_output().expect("run the round trip");
                assert!(
                    run.status.success(),
                    "printed with stringcalls {opt} and built by {cc} {level} computes a different value:\n{}\n{text}",
                    String::from_utf8_lossy(&run.stdout)
                );
            }
        }
    }
}
