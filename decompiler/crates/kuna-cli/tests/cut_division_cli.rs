//! A 128-bit division of which a few bytes are read.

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
fn divides_at_the_width_of_the_operands() {
    // typedef unsigned u32; typedef int i32; typedef unsigned long long u64; typedef long long i64; typedef unsigned short u16; typedef short i16; typedef unsigned char u8; typedef signed char i8;
    // typedef struct { u32 a; i32 b; u16 c; i16 d; } S;
    // u32 f(S *p, i32 x1, i16 x2)
    // {
    //   u64 v = (i8)((u32)x1 << 15 | (u32)x1 >> 17);
    //   p->d = (x2 << 8) | (v / 3600);
    //   return 0;
    // }
    let bytes = [
        0xc1, 0xee, 0x11, 0x89, 0xd1, 0x31, 0xd2, 0x48, 0x0f, 0xbe, 0xc6, 0xbe, 0x10, 0x0e, 0x00, 0x00, 0xc1,
        0xe1, 0x08, 0x48, 0xf7, 0xf6, 0x09, 0xc1, 0x31, 0xc0, 0x66, 0x89, 0x4f, 0x0a, 0xc3,
    ];
    let output = decompile(&bytes, &[
        "--raw-image", "--target", "x86:LE:64:default:gcc", "--base", "0x10000", "--entry", "0x10000",
    ]);
    let code = body(&output, 0x10000);
    assert!(!code.contains("_0_12_"), "{code}");
    assert!(!code.contains("ZEXT812"), "{code}");
}
