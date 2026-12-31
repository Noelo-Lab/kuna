//! `decompile-project` on targets that keep data in memories apart from the
//! code: each object is declared, defined and listed from its own memory.

use crate::common;
use crate::common::process::Capped as _;
use std::path::Path;
use std::process::Command;

/// A program that reads the bytes at `at` and at 8 past it, and writes the one
/// after the first. Its code covers the same numbers, so bytes borrowed from
/// CODE would show as `0xc5` or an opcode.
struct Target {
    language: &'static str,
    base: u64,
    code: &'static [u8],
    space: &'static str,
    at: u64,
    /// `dat_` and the space, where another memory is the default for data.
    prefix: &'static str,
}

const AVR: &[u8] = b"\x80\x91\x00\x02\x90\x91\x08\x02\x89\x0f\x80\x93\x01\x02\x08\x95";
const MOVX: &[u8] = b"\x90\x02\x00\xe0\xf8\x90\x02\x08\xe0\x28\x90\x02\x01\xf0\x22";
const DIRECT: &[u8] = b"\xe5\x30\x25\x38\xf5\x31\x22";
const PIC24: &[u8] =
    b"\x00\x40\x80\x00\x41\x40\x80\x00\x01\x00\x40\x00\x10\x40\x88\x00\x00\x00\x06\x00";

const fn target(language: &'static str, base: u64, code: &'static [u8], space: &'static str, at: u64) -> Target {
    Target { language, base, code, space, at, prefix: "dat_" }
}

const fn apart(prefix: &'static str, target: Target) -> Target {
    Target { prefix, ..target }
}

const TARGETS: &[Target] = &[
    target("avr8:LE:16:default:gcc", 0x100, AVR, "mem", 0x200),
    target("avr8:LE:16:extended:gcc", 0x100, AVR, "mem", 0x200),
    target("avr8:LE:16:atmega256:gcc", 0x100, AVR, "mem", 0x200),
    target("PIC-16:LE:16:PIC-16:default", 0x10, b"\x83\x12\x03\x13\x20\x08\x28\x07\xa1\x00\x08\x00", "DATA", 0x20),
    target("PIC-16:LE:16:PIC-16F:default", 0x10, b"\x20\x00\x20\x08\x28\x07\xa1\x00\x08\x00", "DATA", 0x20),
    target("PIC-24F:LE:24:default:default", 0x400, PIC24, "ram", 0x800),
    target("dsPIC30F:LE:24:default:default", 0x400, PIC24, "ram", 0x800),
    target("dsPIC33E:LE:24:default:default", 0x400, PIC24, "ram", 0x800),
    apart("dat_DATA_", target("PIC-18:LE:24:PIC-18:default", 0x20, b"\x20\x50\x28\x24\x21\x6e\x12\x00", "DATA", 0x20)),
    apart("dat_INTMEM_", target("8048:LE:16:default:default", 0x20, b"\xb8\x20\xf0\xb9\x28\x61\xb8\x21\xa0\x83", "INTMEM", 0x20)),
    apart("dat_EXTMEM_", target("8048:LE:16:default:default", 0x20, b"\xb8\x20\x80\xaa\xb8\x28\x80\x6a\xb8\x21\x90\x83", "EXTMEM", 0x20)),
    apart("dat_EXTMEM_", target("8051:BE:16:default:default", 0x200, MOVX, "EXTMEM", 0x200)),
    apart("dat_INTMEM_", target("8051:BE:16:default:default", 0x30, DIRECT, "INTMEM", 0x30)),
    apart("dat_EXTMEM_", target("8051:BE:24:cip-51:default", 0x200, MOVX, "EXTMEM", 0x200)),
    apart("dat_INTMEM_", target("80390:BE:24:default:default", 0x30, DIRECT, "INTMEM", 0x30)),
    apart("dat_RAM_", target("M8C:BE:16:default:default", 0x20, b"\x51\x20\x02\x28\x53\x21\x7f", "RAM", 0x20)),
];

struct Export {
    c: String,
    h: String,
    /// The `; --- data ---` tail.
    data: String,
}

/// Exports the code of `target` with `regions`, each `SPACE:BASE:MODE` and its bytes.
fn export(dir: &Path, target: &Target, regions: &[(String, &[u8])], extra: &[&str]) -> Export {
    let image = dir.join("code.bin");
    let mut code = target.code.to_vec();
    code.resize(64, 0xc5);
    std::fs::write(&image, code).unwrap();
    let out = dir.join("out");
    let _ = std::fs::remove_dir_all(&out);
    let base = format!("{:#x}", target.base);
    let banks: Vec<String> = regions
        .iter()
        .enumerate()
        .map(|(n, (bank, bytes))| {
            let file = dir.join(format!("bank{n}"));
            std::fs::write(&file, bytes).unwrap();
            format!("{bank}:{}", file.display())
        })
        .collect();
    let mut args = vec![
        "decompile-project", image.to_str().unwrap(), "-o", out.to_str().unwrap(), "--raw-image",
        "--target", target.language, "--base", &base, "--addr", &base,
    ];
    for bank in &banks {
        args.extend(["--raw-region", bank]);
    }
    args.extend(extra);
    let (stdout, stderr, rc) = common::run_kuna(&args);
    assert_eq!(rc, 0, "{}: {stdout} {stderr}", target.language);
    let read = |name: &str| std::fs::read_to_string(out.join(name)).unwrap_or_default();
    let asm = read("code.bin.asm");
    Export {
        c: read("code.bin.c"),
        h: read("code.bin.h"),
        data: asm.split_once("; --- data ---").map_or(String::new(), |(_, tail)| tail.to_string()),
    }
}

/// The lines under `label` in a data tail.
fn listed<'a>(export: &'a Export, label: &str) -> Vec<&'a str> {
    let start = format!("{label}:  ;");
    export.data.lines().skip_while(|l| !l.starts_with(&start)).skip(1).take_while(|l| !l.is_empty()).collect()
}

const WRITABLE: &[&str] = &["--option", "readonly", "off"];

/// Whether loads fold does not matter: the values come from the dump. Only the
/// first object is held whole, and code at the same numbers fills no gap.
#[test]
fn every_separate_memory_gives_its_own_objects_and_initial_values() {
    let dir = tempfile::tempdir().unwrap();
    for t in TARGETS {
        let word = t.language.contains("PIC-24") || t.language.contains("dsPIC");
        let (first, value) = if word { ("0x3412", "12 34") } else { ("0x12", "12") };
        let name = |offset: u64| format!("{}{:x}", t.prefix, t.at + offset);
        for mode in ["rw", "r"] {
            let got = export(dir.path(), t, &[(format!("{}:{:#x}:{mode}", t.space, t.at), &[0x12, 0x34, 0x56, 0x78])], WRITABLE);
            let what = format!("{} {} {mode}\n{}\n{}\n{}", t.language, t.space, got.h, got.c, got.data);
            let place = format!("/* {}:{:#x} */", t.space, t.at);
            let body = got.c.split("/* Initial values").next().unwrap();
            for offset in [0, 8] {
                assert!(body.contains(&name(offset)), "{offset}: {what}");
                assert!(got.h.contains(&format!(" {};", name(offset))), "{offset}: {what}");
            }
            let defined = got.c.lines().find(|l| l.contains(&format!("{} = ", name(0))) && l.ends_with(&place));
            assert!(defined.is_some_and(|l| l.contains(first) || l.contains(" = 18;") || l.contains(" = 13330;")), "{what}");
            assert!(got.h.lines().any(|l| l.starts_with("extern ") && l.ends_with(&place)), "{what}");
            // The write's own object is held, the read past the dump is not.
            assert!(!got.c.contains(&format!("{} = 0x", name(8))) && !got.c.contains("c5"), "{what}");
            assert!(listed(&got, &name(0))[0].contains(&format!(": {value} ")), "{what}");
            let hole = listed(&got, &name(8));
            assert!(hole.len() == 1 && hole[0].contains("?? (uninitialized/unmapped, 32 bytes)"), "{what}");
            // The listing keeps what a gap in the dump cuts short.
            let written = listed(&got, &name(if word { 2 } else { 1 }));
            let (held, rest) = if word { ("56 78", 4) } else { ("34 56 78", 4) };
            assert_eq!(written.len(), 2, "{what}");
            assert!(written[0].contains(held) && written[1].contains(&format!("unmapped, {rest} bytes")), "{what}");
        }
        // Without the dump no byte is known, whatever the code holds there.
        let flat = export(dir.path(), t, &[], WRITABLE);
        let what = format!("{} {} flat\n{}\n{}\n{}", t.language, t.space, flat.h, flat.c, flat.data);
        assert!(!flat.c.contains("Initial values"), "{what}");
        assert!(flat.h.contains(&format!(" {};", name(0))), "{what}");
        assert!(listed(&flat, &name(0)).iter().all(|l| l.contains("??")), "{what}");
    }
}

#[test]
fn typed_objects_are_defined_as_the_header_declares_them() {
    let dir = tempfile::tempdir().unwrap();
    for t in TARGETS {
        let state = format!("data [{},{:#x}] unsigned char table[4]", t.space, t.at);
        let extra = ["--option", "readonly", "off", "--assert", &state];
        let got = export(dir.path(), t, &[(format!("{}:{:#x}:rw", t.space, t.at), &[0x12, 0x34, 0x56, 0x78])], &extra);
        let what = format!("{} {}\n{}\n{}\n{}", t.language, t.space, got.h, got.c, got.data);
        let place = format!("/* {}:{:#x} */", t.space, t.at);
        assert!(got.h.contains(&format!("extern unsigned char table[4]; {place}\n")), "{what}");
        assert!(got.c.contains(&format!("unsigned char table[4] = {{0x12, 0x34, 0x56, 0x78}}; {place}\n")), "{what}");
        assert!(listed(&got, "table")[0].contains(": 12 34 56 78 "), "{what}");
        // Held in part: the bytes are kept, and C gets no zeros for the rest.
        let got = export(dir.path(), t, &[(format!("{}:{:#x}:rw", t.space, t.at), &[0x12, 0x34, 0x56])], &extra);
        let what = format!("{} {}\n{}\n{}", t.language, t.space, got.c, got.data);
        assert!(!got.c.contains("table[4] = "), "{what}");
        assert!(got.c.contains("is not defined: the image holds only a part of it"), "{what}");
        assert!(got.c.contains(&format!("{}:{:#x}: 12 34 56 */", t.space, t.at)), "{what}");
        assert_eq!(listed(&got, "table").len(), 2, "{what}");
    }
}

/// An object only a computed pointer reaches is defined too, since a caller
/// typed it; a selection defines what its functions name, so `--addr` runs of
/// banked code leave it out.
#[test]
fn a_banked_access_names_no_object() {
    let dir = tempfile::tempdir().unwrap();
    let code = b"\x10\x02\xd8\x01\x31\x00\x00\x08";
    for language in ["PIC-12:LE:16:PIC-12C5xx:default", "PIC-16:LE:16:PIC-16C5x:default"] {
        let t = target(language, 0x8, code, "DATA", 0x10);
        let state = "data [DATA,0x10] unsigned char table[4]";
        let got = export(dir.path(), &t, &[("DATA:0x10:rw".into(), &[0x12, 0x34, 0x56, 0x78])], &["--assert", state]);
        assert!(!got.c.contains("table"), "{language}: {}", got.c);
        let image = dir.path().join("code.bin");
        let bank = format!("DATA:0x10:rw:{}", dir.path().join("bank0").display());
        let out = dir.path().join("whole");
        let (stdout, stderr, rc) = common::run_kuna(&[
            "decompile-project", image.to_str().unwrap(), "-o", out.to_str().unwrap(), "--raw-image", "--target",
            language, "--base", "0x8", "--entry", "0x8", "--raw-region", &bank, "--assert", state,
        ]);
        assert_eq!(rc, 0, "{stdout} {stderr}");
        let c = std::fs::read_to_string(out.join("code.bin.c")).unwrap();
        assert!(c.contains("unsigned char table[4] = {0x12, 0x34, 0x56, 0x78}; /* DATA:0x10 */"), "{language}: {c}");
    }
}

/// `mov a,30; mov r0,a; mov dptr,#30; movx a,@dptr; add a,r0; mov 31,a`:
/// one number in two memories is two objects, and code there is neither.
#[test]
fn one_number_in_two_memories_is_two_objects() {
    let dir = tempfile::tempdir().unwrap();
    let t = target("8051:BE:16:default:default", 0x30, b"\xe5\x30\xf8\x90\x00\x30\xe0\x28\xf5\x31\x22", "INTMEM", 0x30);
    let banks: [(String, &[u8]); 2] = [("INTMEM:0x30:rw".into(), &[0x11, 0x22]), ("EXTMEM:0x30:rw".into(), &[0x33, 0x44])];
    for layout in ["single", "per-function"] {
        let got = export(dir.path(), &t, &banks, &["--option", "readonly", "off", "--layout", layout]);
        let what = format!("{layout}\n{}\n{}\n{}", got.h, got.c, got.data);
        for (space, value) in [("INTMEM", "11"), ("EXTMEM", "33")] {
            let name = format!("dat_{space}_30");
            assert!(got.h.contains(&format!(" {name}; /* {space}:0x30 */")), "{what}");
            assert!(got.c.lines().any(|l| l.contains(&format!(" {name} = ")) && l.ends_with(&format!("/* {space}:0x30 */"))), "{what}");
            assert!(got.data.contains(&format!("{name}:  ; {space}:0x30\n  00000030: {value} ")), "{what}");
        }
        assert!(!got.data.contains("e5"), "{what}");
        // Nor does the bit at that number come along with a selection.
        assert!(!got.data.contains("BITS:"), "{what}");
    }
    let got = export(dir.path(), &t, &banks, &["--stream", "--option", "readonly", "off"]);
    assert_eq!(got.c.matches("/* INTMEM:0x30 */").count(), 1, "{}", got.c);
    let names = ["--assert", "data [INTMEM,0x30] unsigned char inside", "--assert", "data [EXTMEM,0x30] unsigned char outside"];
    let got = export(dir.path(), &t, &banks, &[WRITABLE, &names].concat());
    assert!(got.c.contains("unsigned char inside = 0x11; /* INTMEM:0x30 */"), "{}", got.c);
    assert!(got.c.contains("unsigned char outside = 0x33; /* EXTMEM:0x30 */"), "{}", got.c);
    assert!(got.data.contains("inside:  ; INTMEM:0x30") && got.data.contains("outside:  ; EXTMEM:0x30"), "{}", got.data);
}

/// `lds r24,0x25; sts 0x201,r24; ret`: a dump's byte for an I/O register is no
/// value the register starts with.
#[test]
fn volatile_storage_is_declared_and_not_defined() {
    let dir = tempfile::tempdir().unwrap();
    let t = target("avr8:LE:16:default:gcc", 0x100, b"\x80\x91\x25\x00\x80\x93\x01\x02\x08\x95", "mem", 0x201);
    let banks: [(String, &[u8]); 2] = [("mem:0x20:rw".into(), &[0x77; 16]), ("mem:0x201:rw".into(), &[0x21])];
    let got = export(dir.path(), &t, &banks, WRITABLE);
    assert!(got.h.lines().any(|l| l.starts_with("extern ") && l.ends_with("/* mem:0x25 */")), "{}", got.h);
    assert!(!got.c.contains("/* mem:0x25 */") && got.c.contains("/* mem:0x201 */"), "{}", got.c);
}

/// Builds the export in `dir` with `main`, which returns 0 when the values are
/// right, and runs it.
fn builds_and_runs(dir: &Path, main: &str) {
    if common::process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("skipping the build of the export: no cc");
        return;
    }
    let out = dir.join("out");
    std::fs::write(out.join("main.c"), format!("#include \"code.bin.h\"\n{main}")).unwrap();
    let exe = out.join("program.exe");
    let build = Command::new("cc")
        .current_dir(&out)
        .args(["-w", "-o", exe.to_str().unwrap(), "code.bin.c", "main.c"])
        .args(common::CC_GCC15_DEMOTE)
        .capped_output()
        .expect("spawn cc");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let run = Command::new(&exe).capped_output().expect("run the export");
    assert!(run.status.success(), "{:?}", run.status);
}

/// The exported C starts with the dump's values and computes with them.
#[test]
fn the_exported_data_builds_with_its_values() {
    let dir = tempfile::tempdir().unwrap();
    let t = target("8051:BE:16:default:default", 0x30, b"\xe5\x30\xf8\x90\x00\x30\xe0\x28\xf5\x31\x22", "INTMEM", 0x30);
    let banks: [(String, &[u8]); 2] = [("INTMEM:0x30:rw".into(), &[0x11, 0x22]), ("EXTMEM:0x30:rw".into(), &[0x33, 0x44])];
    export(dir.path(), &t, &banks, WRITABLE);
    let main = "int main(void) { if (dat_INTMEM_31 != 0x22) return 1; sub_30(); return dat_INTMEM_31 != 0x44; }";
    builds_and_runs(dir.path(), main);

    let t = target("8051:BE:16:default:default", 0x200, MOVX, "EXTMEM", 0x200);
    let typed = [
        "--option", "readonly", "off", "--assert", "typedef struct Item { unsigned char kind; char text[4]; short level; };",
        "--assert", "data [EXTMEM,0x200] unsigned char first", "--assert", "data [EXTMEM,0x208] struct Item item",
    ];
    let bytes = b"\x05\0\0\0\0\0\0\0\x07abc\0\0\xff\xfe";
    let got = export(dir.path(), &t, &[("EXTMEM:0x200:rw".into(), bytes)], &typed);
    assert!(got.c.contains("item = {.kind = 0x7, .text = \"abc\", .level = -2}; /* EXTMEM:0x208 */"), "{}\n{}", got.h, got.c);
    builds_and_runs(dir.path(), "int main(void) { return item.level != -2 || item.text[2] != 'c' || item.kind != 7 || first != 5; }");
}

/// The 8051 stores a wide value high byte first and AVR low byte first.
#[test]
fn a_wide_value_keeps_the_byte_order_of_its_target() {
    let dir = tempfile::tempdir().unwrap();
    for (language, base, code, space, value) in [
        ("avr8:LE:16:default:gcc", 0x100, AVR, "mem", "0x3412"),
        ("8051:BE:16:default:default", 0x200, MOVX, "EXTMEM", "0x1234"),
    ] {
        let t = target(language, base, code, space, 0x200);
        let state = format!("data [{space},0x200] unsigned short level");
        let got = export(dir.path(), &t, &[(format!("{space}:0x200:rw"), &[0x12, 0x34])], &["--assert", &state]);
        assert!(got.c.contains(&format!("unsigned short level = {value}; /* {space}:0x200 */")), "{}", got.c);
    }
}

/// One memory needs no qualifier and gets no definitions, and its words are
/// listed at their own addresses.
#[test]
fn a_unified_memory_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let t = target("8051:BE:24:mx51:default", 0x30, DIRECT, "RAM", 0x7f0030);
    let got = export(dir.path(), &t, &[("RAM:0x7f0030:rw".into(), &[0x12, 0x34])], WRITABLE);
    assert!(got.c.contains("dat_7f0031 = dat_7f0030 + dat_7f0038;"), "{}", got.c);
    assert!(!got.c.contains("Initial values") && !got.h.contains("RAM:"), "{} {}", got.c, got.h);
    assert!(got.data.contains("dat_7f0030:  ; 0x7f0030\n  007f0030: 12 "), "{}", got.data);

    let code = b"\x02\x80\x02\x00\x02\xc0\x02\x08\x02\x40\x02\x01\x02\xaf";
    let t = target("CP1600:BE:16:default:default", 0x100, code, "ram", 0x200);
    let got = export(dir.path(), &t, &[("ram:0x200:rw".into(), &[0x12, 0x34, 0x56, 0x78])], WRITABLE);
    assert!(got.data.contains("dat_400:  ; 0x200\n  00000200: 12 34 "), "{}", got.data);
}

/// The processor spec names every CSR in a memory of its own. The file holds none.
#[test]
fn names_of_an_unmapped_memory_stay_out_of_the_tail() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    let (_, stderr, status) =
        common::run_kuna(&["decompile-project", &common::fixture("fmt_riscv64"), "-o", out.to_str().unwrap()]);
    assert_eq!(status, 0, "{stderr}");
    let asm = std::fs::read_dir(&out).unwrap().map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "asm")).expect("a listing");
    let text = std::fs::read_to_string(asm).unwrap();
    let data = text.split_once("; --- data ---").expect("a data tail").1;
    assert!(!data.contains("csreg:"), "{data}");
}
