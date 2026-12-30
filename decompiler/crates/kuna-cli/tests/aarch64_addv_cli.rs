//! `addv` into a byte register clears the rest of the vector register.

use crate::common;

#[test]
fn a_population_count_has_no_leftover_bytes() {
    // fmov s0,w0; cnt v0.8b,v0.8b; addv b0,v0.8b; fmov w0,s0; ret
    let words = [0x1e270000_u32, 0x0e205800, 0x0e31b800, 0x1e260000, 0xd65f03c0];
    let image = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(image.path(), words.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    let specs = common::repo_root().join("specs");
    let (stdout, stderr, status) = common::run_kuna(&[
        "decompile-all", image.path().to_str().unwrap(), "--raw-image", "--target", "AARCH64:LE:64:v8A", "--base",
        "0x10000", "--entry", "0x10000", "--sleighpath", specs.to_str().unwrap(),
    ]);
    assert_eq!(status, 0, "{stderr}");
    assert!(stdout.contains("POPCOUNT") && !stdout.contains("CONCAT"), "{stdout}");
}
