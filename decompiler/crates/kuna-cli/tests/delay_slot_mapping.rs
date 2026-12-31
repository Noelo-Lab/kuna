use crate::common::run_kuna;

#[test]
fn delayed_returns_do_not_read_zero_padding_as_immediate_bits() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("delayed.bin");
    let path = file.to_str().unwrap();
    // jr ra; li v0,42 (MIPS32 and MIPS16), retl; mov 42,%o0 (SPARC).
    for (target, transfer, slot) in [
        ("MIPS:BE:32:default", &[0x03, 0xe0, 0x00, 0x08][..], &[0x24, 0x02, 0x00, 0x2a][..]),
        ("MIPS:BE:32:16e", &[0xe8, 0x20], &[0x6a, 0x2a]),
        ("sparc:BE:32:default", &[0x81, 0xc3, 0xe0, 0x08], &[0x90, 0x10, 0x20, 0x2a]),
    ] {
        let code = [transfer, slot].concat();
        let decompile = || run_kuna(&[
            "decompile", path, "0x1000", "--raw-image", "--base", "0x1000", "--target", target,
        ]);
        for n in transfer.len()..code.len() {
            std::fs::write(&file, &code[..n]).unwrap();
            let (out, err, status) = decompile();
            assert_ne!(status, 0, "{target} accepted {n} bytes: {out}");
            assert!(out.is_empty() && !err.is_empty(), "{target}: {out} {err}");
        }
        std::fs::write(&file, code).unwrap();
        let (out, err, status) = decompile();
        assert_eq!(status, 0, "{target}: {err}");
        assert!(out.contains("return 0x2a;"), "{target}: {out}");
    }
}
