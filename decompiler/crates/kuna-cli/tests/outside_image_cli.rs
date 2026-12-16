//! (kuna) An address argument outside the image. Every address is read as
//! hexadecimal while `--json` gives addresses in decimal, so one copied from there
//! selects a place far outside the image: `kuna xrefs` answered `0 references` to
//! it, as it answers about an address nothing references.

use serde_json::Value;

use crate::common;

/// An ELF executable linked at 0x400000, whose `main` is at 0x40071d = 4196125.
const ELF: &str = "fauxware";
const MEANT: &str = "; addresses are hexadecimal, and 4196125 read as decimal is 0x40071d, which is mapped";
const UNUSED: &str =
    "no direct call or jump goes there, and reads, writes and other uses of it are not tracked";

fn outside(address: &str, so: &str, meant: &str) -> String {
    format!("{address} is outside the image, which spans 0x400000-0x601060: {so}{meant}")
}

fn xrefs(path: &str, direction: &str, target: &str) -> (String, Value) {
    let args = ["xrefs", path, direction, target];
    let (text, stderr, code) = common::run_kuna(&args);
    assert_eq!(code, 0, "{args:?}: {stderr}");
    let (json, stderr, code) = common::run_kuna(&[&args[..], &["--json"]].concat());
    assert_eq!(code, 0, "{args:?}: {stderr}");
    (text, serde_json::from_str(&json).unwrap())
}

#[test]
fn xrefs_says_so_instead_of_reporting_zero_references() {
    let elf = common::fixture(ELF);
    for (direction, target, so) in [
        ("--to", "4196125", UNUSED),
        ("--to", "0x4196125", UNUSED),
        ("--from", "4196125", "nothing was decoded there"),
    ] {
        let (text, doc) = xrefs(&elf, direction, target);
        let expected = outside("0x4196125", so, MEANT);
        assert_eq!(text, format!("# {expected}\n"), "{direction} {target}");
        assert_eq!(doc["count"], 0);
        assert_eq!(doc["target"]["address_hex"], "0x4196125");
        assert_eq!(doc["coverage"]["section"], Value::Null);
        assert_eq!(doc["coverage"]["notes"], serde_json::json!([expected]), "{direction} {target}");
    }
    // The decimal reading is outside too, so there is none to offer.
    let (text, _) = xrefs(&elf, "--to", "0x9999999");
    assert_eq!(text, format!("# {}\n", outside("0x9999999", UNUSED, "")));
}

/// The image with the bytes `old` replaced by `new` at the one place they are.
fn patched(old: &[u8], new: &[u8]) -> String {
    let mut bytes = std::fs::read(common::fixture(ELF)).unwrap();
    let found: Vec<usize> = (0..bytes.len()).filter(|&at| bytes[at..].starts_with(old)).collect();
    assert_eq!(found.len(), 1, "{old:x?}");
    bytes[found[0]..][..new.len()].copy_from_slice(new);
    let path = common::scratch_file("outside-image", "elf");
    std::fs::write(&path, &bytes).unwrap();
    path.to_str().unwrap().to_string()
}

/// An address inside the image keeps its count, and so does one outside it that
/// code calls, as firmware calls its ROM.
#[test]
fn xrefs_still_counts_what_it_lists() {
    let (text, doc) = xrefs(&common::fixture(ELF), "--to", "0x40071e");
    assert_eq!(text, "# 0 references to 0x40071e\n");
    assert_eq!(doc["coverage"]["notes"], serde_json::json!([]));

    // 0x4007ce: call 0x4006fd  ->  call 0x701050
    let calls = patched(&[0xe8, 0x2a, 0xff, 0xff, 0xff], &[0xe8, 0x7d, 0x08, 0x30, 0x00]);
    let (text, doc) = xrefs(&calls, "--to", "0x701050");
    assert!(text.starts_with("# 1 reference to sub_701050 @ 0x701050\n0x4007ce\tcall\tmain+0xb1\t"), "{text}");
    assert_eq!(doc["coverage"]["notes"], serde_json::json!([]));
    // A `--kind` that leaves the row out does not make the address unused.
    let (text, _, _) = common::run_kuna(&["xrefs", &calls, "--to", "0x701050", "--kind", "read"]);
    assert_eq!(text, "# 0 references to sub_701050 @ 0x701050\n");
}

/// The walk files a read only of mapped memory, so a device register's count of
/// zero would be false.
#[test]
fn xrefs_does_not_count_the_uses_it_does_not_track() {
    // 0x4005d9: cmp byte [0x601050],0  ->  cmp byte [0x701050],0
    let reads = patched(
        &[0x80, 0x3d, 0x70, 0x0a, 0x20, 0x00, 0x00],
        &[0x80, 0x3d, 0x70, 0x0a, 0x30, 0x00, 0x00],
    );
    let (text, _) = xrefs(&reads, "--to", "0x701050");
    assert_eq!(text, format!("# {}\n", outside("0x701050", UNUSED, "")));
}

/// The commands that refuse an unmapped address name the decimal reading too.
#[test]
fn a_refusal_names_the_decimal_reading() {
    let elf = common::fixture(ELF);

    for (args, refusal) in [
        (&["decompile", &elf, "--addr", "4196125"][..], "address 0x4196125 is not mapped in this input"),
        (&["decompile-all", &elf, "--addr", "4196125"], "address 0x4196125 is not mapped in this input"),
        (&["read", &elf, "4196125"], "no bytes mapped at 0x4196125"),
        (&["disassemble", &elf, "4196125"], "no bytes mapped at 0x4196125"),
        (&["raw-pcode", &elf, "4196125"], "no bytes mapped at 0x4196125"),
    ] {
        let (_, stderr, code) = common::run_kuna(args);
        assert_eq!(code, 1, "{args:?}: {stderr}");
        assert!(stderr.contains(refusal) && stderr.trim_end().ends_with(MEANT), "{args:?}: {stderr}");
    }
    let (_, stderr, _) = common::run_kuna(&["decompile", &elf, "--addr", "0x9999999"]);
    assert!(!stderr.contains("decimal"), "{stderr}");
}
