//! A sign extension by two shifts of a field wider than one bit.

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
fn a_field_whose_top_bit_is_clear_is_itself() {
    // typedef unsigned u32; typedef int i32; typedef unsigned long long u64; typedef long long i64; typedef unsigned short u16; typedef short i16; typedef unsigned char u8; typedef signed char i8;
    // u16 f(i64 x0, u8 x1, i32 x2)
    // {
    //   u64 v = 0;
    //   u32 w = (u8)~x2 / 100;
    //   if ((u32)x1 % 5 == 0)
    //     x2 += (i8)(w * 2);
    //   else {
    //     v = __builtin_bswap32(x1 - 4095u);
    //     x2 -= ((u32)v << 2) * (w - v);
    //   }
    //   return __builtin_clz((u32)(x1 - x2) | 1u);
    // }
    let bytes = [
        0x10, 0xb5, 0x05, 0x24, 0xb2, 0xfb, 0xf4, 0xf4, 0xd9, 0x43, 0x64, 0x20, 0x04, 0xeb, 0x84, 0x04, 0x14,
        0x1b, 0xc9, 0xb2, 0xe4, 0xb2, 0xb1, 0xfb, 0xf0, 0xf1, 0x4c, 0xb9, 0x41, 0xf3, 0x06, 0x01, 0x03, 0xeb,
        0x41, 0x03, 0xd0, 0x1a, 0x40, 0xf0, 0x01, 0x00, 0xb0, 0xfa, 0x80, 0xf0, 0x10, 0xbd, 0xa2, 0xf6, 0xff,
        0x70, 0x00, 0xba, 0x84, 0x00, 0x09, 0x1a, 0x01, 0xfb, 0x14, 0x33, 0xf1, 0xe7,
    ];
    let output = decompile(&bytes, &[
        "--raw-image", "--target", "ARM:LE:32:v7:default", "--base", "0x10000", "--isa", "thumb",
        "--entry", "0x10000",
    ]);
    let code = body(&output, 0x10000);
    assert!(code.contains("* 2;"), "{code}");
    assert!(!code.contains("* -2"), "{code}");
}
