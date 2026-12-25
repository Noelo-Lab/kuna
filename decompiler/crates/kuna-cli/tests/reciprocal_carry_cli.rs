//! `x + (x * m >> 32)` is a 65-bit product, so it is one only on the way to a division.

use crate::common;

#[test]
fn a_product_that_would_lose_its_carry_is_not_formed() {
    // The steps of x / 7 predicated apart: umullge r1,ip,ip,r3; subge r3,r3,ip;
    // addge ip,ip,r3,lsr #1; ...; lsrge ip,ip,#2
    let words = [
        0xe0823000_u32, 0xe1530000, 0xa1a03ee0, 0xa304c925, 0xa342c492, 0xb3a0c001, 0xa08c139c, 0xe3a01000,
        0xa043300c, 0xa08cc0a3, 0xe1a03a00, 0xe6bf3f33, 0xe0822003, 0xa1a0c12c, 0xe6ff2072, 0xe2822c01, 0xe02c0182,
        0xe12fff1e,
    ];
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), bytes).unwrap();
    let specs = common::repo_root().join("specs");
    let (stdout, stderr, status) = common::run_kuna(&[
        "decompile-all", image.path().to_str().unwrap(), "--raw-image", "--target", "ARM:LE:32:v7:default", "--base",
        "0x10000", "--entry", "0x10000", "--isa", "arm", "--sleighpath", specs.to_str().unwrap(),
    ]);
    assert_eq!(status, 0, "{stderr}");
    assert!(stdout.contains("0x24924925") && !stdout.contains("0x124924925"), "{stdout}");
}
