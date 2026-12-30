//! Terms of a sum collected into one whose old value had known zero bits.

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
fn an_index_from_a_collected_sum_stays() {
    // typedef struct { int b; signed char f; unsigned h[4]; } S;
    // unsigned g(S *p, unsigned x, unsigned v) { v += (p->f + v) << 7; if ((x & 7) == 1) p->h[v & 3] = v << 18; return v; }
    let bytes = [
        0xd4, 0x30, 0xd0, 0xe1, 0x07, 0x10, 0x01, 0xe2, 0x01, 0x00, 0x51, 0xe3, 0x02, 0x30, 0x83, 0xe0, 0x83,
        0x23, 0x82, 0xe0, 0x03, 0x30, 0x02, 0x02, 0x02, 0x30, 0x83, 0x02, 0x02, 0x19, 0xa0, 0x01, 0x03, 0x11,
        0x80, 0x07, 0x02, 0x00, 0xa0, 0xe1, 0x1e, 0xff, 0x2f, 0xe1,
    ];
    let output = decompile(&bytes, &[
        "--raw-image", "--target", "ARM:LE:32:v7:default", "--base", "0x10000", "--isa", "arm", "--entry",
        "0x10000",
    ]);
    let code = body(&output, 0x10000);
    assert!(code.contains("& 3"), "{code}");
}
