//! An asserted six-byte result uses the low word of D0 and all of D1.
use crate::common;

#[test]
fn a_short_join_starts_partway_through_the_first_register() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("sample");
    let project = dir.path().join("out");
    // moveq #7,d0; moveq #9,d1; rts
    std::fs::write(&image, [0x70, 7, 0x72, 9, 0x4e, 0x75]).unwrap();
    let (_, stderr, status) = common::run_kuna(&[
        "decompile-project", image.to_str().unwrap(), "--raw-image", "--target", "68000:BE:32:default",
        "--base", "0x40", "--entry", "0x40", "--addr", "0x40", "--define-function", "0x40",
        "--assert-strict", "--assert", "typedef struct Sample { unsigned short x, y, z; };",
        "--assert", "prototype 0x40 struct Sample sample(void)", "-o", project.to_str().unwrap(),
    ]);
    assert_eq!(status, 0, "{stderr}");
    let body = std::fs::read_to_string(project.join("sample.c")).unwrap();
    let result = body.lines().find_map(|line| line.trim().strip_prefix("return "))
        .and_then(|value| value.strip_suffix(';')).unwrap();
    for (field, value) in [("x", 7), ("y", 0), ("z", 9)] {
        assert!(body.contains(&format!("{result}.{field} = {value};")), "{body}");
    }
}
