//! A register a function reads in part and hands on whole.

use crate::common;

fn decompile(bytes: &[u8], options: &[&str]) -> String {
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), bytes).unwrap();
    let specs = common::repo_root().join("specs");
    let mut args = vec!["decompile-all", image.path().to_str().unwrap(), "--sleighpath", specs.to_str().unwrap()];
    args.extend(options);
    let (stdout, stderr, status) = common::run_kuna(&args);
    assert_eq!(status, 0, "{stderr}");
    stdout
}

fn body(output: &str, entry: u32) -> &str {
    let start = output.find(&format!(" @ {entry:#x}")).unwrap_or_else(|| panic!("{entry:#x}: {output}"));
    output[start..].split("\n}\n").next().unwrap()
}

#[test]
fn a_word_read_as_a_short_and_passed_on() {
    // #define N __attribute__((noinline))
    // typedef struct { int a, b; short c; } S;
    // N void g(S *p, unsigned x) { p->a = x; p->b = x >> 9; }
    // N int f(S *p, unsigned x) { unsigned v = (unsigned short)x / 6; g(p, x); return p->c * v - (p->b | v); }
    let bytes = [
        0x89, 0x37, 0xc1, 0xee, 0x09, 0x89, 0x77, 0x04, 0xc3, 0x0f, 0x1f, 0x80, 0x00, 0x00, 0x00, 0x00, 0x55,
        0x53, 0x50, 0x48, 0x89, 0xfb, 0x0f, 0xb7, 0xc6, 0x69, 0xe8, 0xab, 0xaa, 0x00, 0x00, 0xc1, 0xed, 0x12,
        0xe8, 0xd9, 0xff, 0xff, 0xff, 0x0f, 0xbf, 0x43, 0x08, 0x0f, 0xaf, 0xc5, 0x0b, 0x6b, 0x04, 0x29, 0xe8,
        0x48, 0x83, 0xc4, 0x08, 0x5b, 0x5d, 0xc3,
    ];
    let output = decompile(&bytes, &[
        "--raw-image", "--target", "x86:LE:64:default:gcc", "--base", "0x10000", "--entry", "0x10000",
        "--entry", "0x10010",
    ]);
    let code = body(&output, 0x10010);
    assert!(code.contains("unsigned int a1"), "{code}");
    assert!(code.contains("sub_10000(a0,a1)"), "{code}");
}
