//! Two stores of a value's halves with a load between them.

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
fn a_half_that_is_read_back_is_stored_first() {
    // unsigned long long f(unsigned x) { return ((unsigned long long)x * x >> 16) * (~(int)x); }
    let bytes = [
        0x57, 0x56, 0x53, 0x83, 0xec, 0x08, 0x8b, 0x4c, 0x24, 0x18, 0x89, 0xc8, 0x89, 0xcb, 0xf7, 0xe1, 0xf7,
        0xd3, 0x89, 0xdf, 0xc1, 0xff, 0x1f, 0x0f, 0xac, 0xd0, 0x10, 0xc1, 0xea, 0x10, 0x89, 0x04, 0x24, 0x8b,
        0x34, 0x24, 0x89, 0xd1, 0x89, 0x54, 0x24, 0x04, 0x89, 0xfa, 0x0f, 0xaf, 0xcb, 0x83, 0xc4, 0x08, 0x0f,
        0xaf, 0xd6, 0x89, 0xf0, 0x01, 0xd1, 0xf7, 0xe3, 0x5b, 0x5e, 0x5f, 0x01, 0xca, 0xc3,
    ];
    let output = decompile(&bytes, &[
        "--raw-image", "--target", "x86:LE:32:default:gcc", "--base", "0x10000", "--entry", "0x10000",
    ]);
    let code = body(&output, 0x10000);
    assert!(code.contains("(unsigned long long)a0 * a0 >> 0x10"), "{code}");
    assert!(!code.contains("stack"), "{code}");
}
