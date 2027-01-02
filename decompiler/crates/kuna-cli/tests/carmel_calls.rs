//! Direct calls in a located image, from hand-written modules in both formats.
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::carmel_image::module;
use crate::common;

const N: u32 = 0x2bec00;
const RETURN: [u32; 2] = [0x2bd800, N];
const SEVEN: [u32; 2] = [0xb1800e, N]; // a0l = 7
const ADD_HALVES: [u32; 2] = [0x120210, N]; // a0l += a0h

/// `call`, `offset` words from the instruction itself.
fn call(offset: i32) -> [u32; 2] {
    let offset = offset as u32 & 0xffffff; // cast: a wrapped 24-bit displacement
    [0x800000 | (offset & 0x3fffff), 0xcf8200 | (offset >> 22)]
}

fn ieee695(code: &[u32]) -> Vec<u8> {
    let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_be_bytes().into_iter().skip(1)).collect();
    module([
        b"\xf0\x20\x00\xf1\xce\x20\x00\x26\x01",
        b"",
        &[&b"\xe6\x01\xc1\xd3\x04text\x03\xe2\xcc\x01\x40\xe2\xd3\x01"[..], &[code.len() as u8]].concat(),
        b"",
        b"",
        &[&b"\xe5\x01\xe2\xd0\x01\x40\xed"[..], &[bytes.len() as u8], &bytes].concat(),
        b"\xe2\xc7\xbe\x40\xbf",
        b"\xe1",
    ])
}

fn tiof(code: &[u32]) -> Vec<u8> {
    let words: Vec<u8> = code.iter().flat_map(|w| std::iter::once(3).chain(w.to_be_bytes().into_iter().skip(1))).collect();
    module([
        b"\xea\x26\x17Object format: Absolute",
        b"",
        &[&b"\xe6\x01\xd2\xc1\xd9\x03\x01c\xe2\xcc\x01\x40\xe2\xd3\x01"[..], &[code.len() as u8]].concat(),
        b"",
        b"",
        &[&b"\xe5\x01\xe2\xd0\x01\x40\xe4"[..], &words].concat(),
        b"\xe2\xc7\x40",
        b"\xe1",
    ])
}

fn raw(code: &[u32]) -> Vec<u8> {
    code.iter().flat_map(|w| w.to_le_bytes().into_iter().take(3)).collect()
}

const RAW: [&str; 7] = ["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x40", "--entry", "0x40"];

fn write(name: &str, bytes: &[u8]) -> PathBuf {
    let file = common::scratch_file(name, "abs");
    std::fs::write(&file, bytes).unwrap();
    file
}

/// The `.c` after its include line, the prototypes of the `.h`, and stderr.
fn export(image: &Path, options: &[&str]) -> (String, String, String) {
    let out = tempfile::tempdir().unwrap();
    let mut argv = vec!["decompile-project", image.to_str().unwrap(), "-o", out.path().to_str().unwrap()];
    argv.extend(options);
    let (stdout, stderr, status) = common::run_kuna(&argv);
    assert_eq!(status, 0, "{argv:?}\n{stderr}\n{stdout}");
    let name = image.file_name().unwrap().to_str().unwrap();
    let read = |ext: &str| std::fs::read_to_string(out.path().join(format!("{name}.{ext}"))).unwrap();
    let (c, h) = (read("c"), read("h"));
    let body = c.split_once('\n').unwrap().1.to_string();
    let prototypes = h.split_once("/* function prototypes */\n").unwrap().1.split_once("\n#endif").unwrap().0.to_string();
    (body, prototypes, stderr)
}

/// The arguments of the first `name(` in `text`, or none.
fn arguments(text: &str, name: &str) -> Vec<String> {
    let at = text.find(&format!("{name}(")).unwrap_or_else(|| panic!("no {name} in {text}")) + name.len() + 1;
    let list = &text[at..at + text[at..].find(')').unwrap()];
    list.split(',').filter(|a| !matches!(*a, "" | "void")).map(str::to_string).collect()
}

fn function<'a>(c: &'a str, name: &str) -> &'a str {
    let at = c.find(&format!("// Function: {name} ")).unwrap_or_else(|| panic!("no {name} in {c}"));
    let end = c[at + 1..].find("// Function: ").map_or(c.len(), |n| at + 1 + n);
    &c[at..end]
}

#[test]
fn repeated_calls_restore_both_halves_from_distinct_frame_words() {
    // A1 starts at five. Each opaque call can change it and leave a pending SP.
    for count in [3, 5] {
        let mut code = vec![0xb1c20a, N];
        let mut sites = Vec::new();
        for _ in 0..count {
            code.extend([0xb03782, N]); // push(a1)
            let site = 0x100 + code.len() as i32;
            sites.push(format!("callproto sub_100::0x{site:x} void sub_140(void)"));
            code.extend(call(0x140 - site));
            code.extend([0xb03382, N, N, N]); // pop(a1)
        }
        code.extend([0x910005, 0xc3608e, N, N]); // *(r3+5) = a1l
        code.extend(RETURN);
        code.resize(64, N);
        let image = write("carmel-save-chain", &raw(&code));
        let mut options = vec![
            "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x100", "--addr", "0x100",
            "--define-function", "0x100", "--assert-strict", "--assert", "prototype 0x100 void sub_100(int *dest)",
            "--assert", "param sub_100::0 r3 int *dest",
        ];
        for site in &sites {
            options.extend(["--assert", site.as_str()]);
        }
        let (c, _, _) = export(&image, &options);
        assert_eq!(c.matches("sub_140();").count(), count, "{c}");
        assert!(c.contains("dest[5] = "), "{c}");
        assert!(!c.contains("Stack0000") && !c.contains("[-1] ="), "{c}");
    }
}

#[test]
fn delayed_save_addresses_refer_to_the_declared_entry_word() {
    let mut code = vec![N; 12];
    code.extend([
        0x800038, 0xcf8a00, N, N, // call 0x44 with one slot
        N, 0x303420, N, N, N, N, // push(r1, r4)
        0x2a0320, N, 0x2c8080, N, // three iterations
        0x3152a2, 0x3152a4, N, N, 0x20d2a2, 0x20d324, // paired stores
        0x303020, N, // pop(r1, r4)
    ]);
    code.extend(RETURN);
    code.resize(0x44, N);
    code.extend(RETURN);
    code.extend([N; 16]);
    let image = write("carmel-save-address", &raw(&code));
    let mut options = vec![
        "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--addr", "0",
        "--option", "readonly", "off",
    ];
    let (c, _, _) = export(&image, &options);
    let name = c.lines().find_map(|line| {
        line.strip_suffix("; // stack + 0x0")?.split_whitespace().last()
    }).expect("declared entry word");
    assert_eq!(c.matches(&format!("&{name};")).count(), 2, "{c}");
    assert!(!c.contains("Stack0000"), "{c}");

    let rename = format!("name sub_0::{name} saved_word");
    options.extend(["--assert-strict", "--assert", &rename]);
    let (renamed, _, _) = export(&image, &options);
    assert!(renamed.contains("saved_word; // stack + 0x0"), "{renamed}");
    assert_eq!(renamed.matches("&saved_word;").count(), 2, "{renamed}");
    assert!(renamed.contains("saved_word = 0;"), "{renamed}");
}

#[test]
fn a_declared_external_does_not_create_a_return_pipeline() {
    // A0L = *(R0+13); A1 = 0x90a; A1H = 0; call outside the image; return.
    let image = write("carmel-external", &raw(&[
        0xa0000d, 0xc36240, 0x80090a, 0xc6c224, 0x800000, 0xc64264,
        call(0x100)[0], call(0x100)[1], RETURN[0], N,
    ]));
    let mut options = RAW.to_vec();
    options.extend(["--addr", "0x40", "--option", "carmelc", "tasking", "--assert-strict",
        "--assert", "function 0x146", "--assert", "prototype 0x146 void sub_146(unsigned int channel,unsigned long callback)"]);
    let (c, _, _) = export(&image, &options);
    assert!(c.contains("sub_146(") && c.contains("0x90a"), "{c}");
    assert!(!c.contains("pendingYoung") && !c.contains("Pipeline:"), "{c}");
    std::fs::remove_file(image).unwrap();
}

#[test]
fn an_indirect_hook_preserves_the_store_operands_at_a_word_address() {
    // callabs(*(long*)0x300); *r0 = r4 || nop; return || nop
    let image = write("carmel-hook-store", &raw(&[0xb80300, 0xcf4401, 0x314008, N, RETURN[0], N]));
    let mut options = RAW.to_vec();
    options.extend(["--assert-strict", "--option", "carmelc", "tasking",
        "--assert", "prototype 0x40 void save(unsigned int *dest,void *value)",
        "--assert", "callproto 0x40 void hook(void)",
        "--assert", "keeps @0x40 r0 r4"]);
    let (c, _, _) = export(&image, &options);
    let call = c.find("(void (*)(void))").unwrap_or_else(|| panic!("{c}"));
    assert!(c[call..].lines().any(|line| line.contains("*dest = ") && line.contains("value;")), "{c}");
    std::fs::remove_file(image).unwrap();
}

#[test]
fn the_entry_word_reloaded_after_an_indirect_call_has_a_definition() {
    // The conditional return leaves the other arm to save R0, call A2 and
    // restore R0. A pending SP update can redirect the load after the call.
    let code = [
        0x8f000c, 0xc2464a, 0x2be05a, N, 0xabec00, N, 0xabec00, N,
        0xb02700, 0x2bcb20, 0xb02600, 0x2bd800,
    ];
    let image = write("carmel-reload-address", &raw(&code));
    let options = [
        "--raw-image", "--target", "Carmel:LE:24:default", "--base", "0", "--addr", "0",
        "--option", "readonly", "off",
    ];
    let (c, _, _) = export(&image, &options);
    let saved = |c: &str| c.lines().find_map(|line| {
        line.strip_suffix("; // stack + 0x0")?.split_whitespace().last().map(|name| name.trim_start_matches('*'))
    }).expect("declared entry word").to_owned();
    let name = saved(&c);
    assert!(c.contains(&format!("&{name};")), "{c}");
    let store = c.find(&format!("{name} = a0;")).expect("R0 saved in the same word");
    assert!(store < c.find("(code *)").expect("unknown indirect call"), "{c}");

    // A locked callback does not go through speculative stack arguments.
    let mut locked = options.to_vec();
    locked.extend(["--assert-strict", "--assert", "prototype 0x0 void *save(void *p)",
        "--assert", "callproto 0x9 void run(void *p)"]);
    let (c, _, _) = export(&image, &locked);
    let name = saved(&c);
    let store = c.find(&format!("{name} = p;")).expect("locked R0 save");
    assert!(store < c.find("(void (*)(void *))").expect("typed indirect call"), "{c}");

    // The fifth pointer uses the same word as the save.
    *locked.last_mut().unwrap() = "callproto 0x9 void run(void *a,void *b,void *c,void *d,void *e)";
    let (c, _, _) = export(&image, &locked);
    let name = saved(&c);
    assert!(c.contains(&format!("&{name};")), "{c}");
    let store = c.find(&format!("{name} = p;")).expect("aliased stack argument");
    assert!(store < c.find("(void (*)(void *,void *,void *,void *,void *))").expect("stack call"), "{c}");
}

#[test]
fn a_saved_loop_status_compares_the_original_fetch_address() {
    // push(pstatus) || disi; pop(pstatus); return {1}; a0l = -3
    let path = write("status-pair", &raw(&[0x3027ca, 0x2be802, 0xb026ca, 0x2bd802, 0x3181fa, N, N, N]));
    for base in ["0x40", "0xe182", "0x1e182"] {
        let (c, _, _) = export(&path, &["--raw-image", "--target", RAW[2], "--base", base, "--entry", base]);
        assert!(c.contains(&format!("lea == {base}")), "{base}: {c}");
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_short_pair_with_a_cleared_low_long_keeps_the_high_word() {
    let path = write("cleared-pair", &raw(&[0x31aa20, N, 0x2d8800, N, 0x2bd800, N])); // a1l = a0l; clr(a0); return
    let (c, h, _) = export(&path, &RAW);
    std::fs::remove_file(path).unwrap();
    assert!(h.contains("undefined6 sub_40("), "{h}");
    let body = function(&c, "sub_40");
    assert!(body.contains("return CONCAT24(a0,0);"), "{body}");
}

#[test]
fn a_high_word_result_keeps_only_the_proven_low_word() {
    for (name, overwrite) in [("kept-low", false), ("changed-low", true)] {
        // a1 = 5L; cmp(a0h,0x842); if (eq1) call 0x4a; *(long*)0x62 = a1; return
        let mut code = vec![0xb1c20a, N, 0x8f0842, 0xc24262];
        code.extend(call(6));
        code.extend([0x890062, 0xc361e2]);
        code.extend(RETURN);
        code.extend([N, N]);
        if overwrite { code.extend([0xb1820e, N]); } // a1l = 7
        code.extend([0x319212, 0x2bd800, N, N]); // a1h = 9 || return
        let path = write(name, &raw(&code));
        let mut options = RAW[..5].to_vec();
        options.extend(["--define-function", "0x40", "--addr", "0x40", "--define-function", "0x4a", "--addr", "0x4a", "--option", "protoorder", "cycles",
            "--assert-strict", "--assert", "prototype 0x4a unsigned int sub_4a(void)", "--assert", "return sub_4a::a1h unsigned int"]);
        let (c, _, _) = export(&path, &options);
        std::fs::remove_file(path).unwrap();
        let body = function(&c, "sub_40");
        assert!(body.contains("sub_4a()"), "{body}");
        assert_eq!(body.contains("CONCAT22(sub_4a(),5)"), !overwrite, "{body}");
    }
}

/// Return a1l:a0, not a1:a0. The high word comes from the incoming a0l.
#[test]
fn a_short_pair_keeps_its_extent_at_the_call() {
    let low = [0x8800f9, 0xc3619e]; // *(long *)(r7-7) = a0
    let high = [0x9100fb, 0xc3609e]; // *(r7-5) = a1l
    let leaf = [0x31aa20, N, 0x31d044, N]; // a1l = a0l; a0 = a2
    for (name, stores) in [("both", [low, high].concat()), ("wide", [low, high].concat()), ("wide-forward", vec![]), ("low", low.to_vec()), ("high", high.to_vec()), ("forward", vec![])] {
        // Shift and store the full accumulator before the call so heritage
        // must split the returned word from a five-byte register range.
        let mut code = if name.starts_with("wide") { vec![0x3e0920, N, 0x31e852, N] } else { vec![] };
        code.extend(call(12 - code.len() as i32));
        code.extend(stores);
        code.extend(RETURN);
        code.resize(12, N);
        code.extend(leaf);
        code.extend(RETURN);
        let path = write(name, &raw(&code));
        let mut options = RAW.to_vec();
        options.extend(["--define-function", "0x40", "--addr", "0x40", "--define-function", "0x4c", "--addr", "0x4c", "--option", "protoorder", "cycles"]);
        let (c, h, _) = export(&path, &options);
        std::fs::remove_file(path).unwrap();
        assert!(h.contains("undefined6 sub_4c("), "{h}");
        let caller = function(&c, "sub_40");
        assert!(!caller.contains("(undefined6)"), "{caller}");
        match name {
            "forward" | "wide-forward" => {
                assert!(h.contains("undefined6 sub_40("), "{h}");
                let result = caller.lines().find_map(|line| line.split_once(" = sub_4c(")).unwrap().0.trim();
                assert!(caller.contains(&format!("return {result};")), "{caller}");
            }
            // The store reads the byte above a0 as well, and only the call sets that.
            "low" => {
                let result = caller.lines().find_map(|line| line.split_once(" = sub_4c(")).unwrap().0.trim();
                assert!(caller.contains(&format!("CONCAT14(SEXT12((char)resultGuard0),(unsigned long)(long)SUB64({result},0));")), "{caller}");
            }
            _ => {
                let result = caller.lines().find_map(|line| line.split_once(" = sub_4c(")).unwrap().0.trim();
                assert!(caller.contains(&format!("undefined6 {result};")), "{caller}");
                assert!(caller.contains(&format!("SUB64({result},4)")), "{caller}");
                if matches!(name, "both" | "wide") {
                    assert!(caller.contains(&format!("SUB64({result},0)")), "{caller}");
                }
            }
        }
    }
}

/// C has no cast from the structure that holds two longs. A caller that uses only
/// part of the first one cuts it from the declared result.
#[test]
fn a_caller_of_a_whole_pair_can_read_only_its_low_long() {
    // link(r7, -5); a0 |= a1; a1 <<= 8; store both longs in the frame, load them, leave(r7)
    let pair = [
        0xbffffb, 0xc6029f, 0x6b0c02, N, 0x3e0910, N, 0x8800fd, 0xc3619e, 0x8900ff, 0xc3619e,
        N, N, N, N, 0xa700fd, 0xc36221, 0xa700ff, 0xc36225, 0x2c580e, N,
    ];
    let long = [0x31d044, N]; // a0 = a2
    let reads: [(&str, &[u32]); 3] = [
        ("low-long", &[0x8800f9, 0xc3619e]),         // *(long *)(r7-7) = a0
        ("low-word", &[0x3150a0, N]),                // *r5 = a0l
        ("low-guarded", &[0x31d140, N, 0x31e852, N]), // a1 = a0, all 40 bits; store a1
    ];
    for (name, read) in reads {
        for (leaf, whole) in [(&pair[..], true), (&long[..], false)] {
            let mut code = call(32).to_vec();
            code.extend(read);
            code.extend(RETURN);
            code.resize(32, N);
            code.extend(leaf);
            code.extend(RETURN);
            let path = write(name, &raw(&code));
            let mut options = RAW.to_vec();
            options.extend(["--define-function", "0x40", "--addr", "0x40", "--define-function", "0x60", "--addr", "0x60", "--option", "protoorder", "cycles"]);
            let (c, h, _) = export(&path, &options);
            std::fs::remove_file(path).unwrap();
            assert_eq!(h.contains("xunknown8 sub_60("), whole, "{name}: {h}");
            let caller = function(&c, "sub_40");
            if !whole {
                assert!(!caller.contains("SUB84("), "{name}: {caller}");
            } else if !caller.contains("SUB84(sub_60(") {
                let result = caller.lines().find_map(|line| line.split_once(" = sub_60(")).unwrap().0.trim();
                assert!(caller.contains(&format!("SUB84({result},0)")), "{name}: {caller}");
            }
        }
    }
}

/// A named three-word record is not the anonymous type SUB64 accepts.
#[test]
fn a_declared_short_pair_is_read_through_its_fields() {
    let code = [
        call(8),
        [0x8800f9, 0xc3619e], // *(long *)(r7-7) = a0
        [0x9100fb, 0xc3609e], // *(r7-5) = a1l
        RETURN,
        [0x31aa20, N], // a1l = a0l
        RETURN,
    ];
    let path = write("short-record", &raw(&code.concat()));
    let mut options = RAW.to_vec();
    options.extend([
        "--define-function", "0x40", "--addr", "0x40", "--define-function", "0x48", "--addr", "0x48",
        "--option", "protoorder", "cycles", "--assert-strict",
        "--assert", "typedef struct Sample { unsigned long data; unsigned int tag; };",
        "--assert", "prototype 0x48 struct Sample sub_48(unsigned long data)",
    ]);
    let (c, h, _) = export(&path, &options);
    std::fs::remove_file(path).unwrap();
    assert!(h.contains("Sample sub_48("), "{h}");
    let caller = function(&c, "sub_40");
    let result = caller.lines().find_map(|line| line.split_once(" = sub_48(")).unwrap().0.trim();
    for field in ["data", "tag"] {
        assert!(caller.contains(&format!("{result}.{field}")), "{caller}");
    }
    assert!(!caller.contains(&format!("SUB64({result},")), "{caller}");
}

/// In the other arm either set a1l = a0l and a0 = a2, reload after the join,
/// write a whole second register or leave the old register untouched.
#[test]
fn a_short_pair_needs_the_same_slice_on_every_path() {
    const LEAF: [u32; 4] = [0x31aa20, N, 0x31d044, N]; // a1l = a0l; a0 = a2
    for (case, tail) in [
        ("mixed", vec![0x2b0030, N, LEAF[0], N, LEAF[2], N]), // goto 0x4e; else as LEAF
        ("reload", vec![N, N, 0xa700f9, 0xc36221, 0xa700fb, 0xc36244]), // a0 = *(long *)(r7-7); a1l = *(r7-5)
        ("wide", vec![0x2b0020, N, 0x31d048, 0x31d14a]), // goto 0x4c; else a0 = a4 || a1 = a5
        ("untouched", vec![N, N]),
        ("whole-reload", vec![0x2b0020, N, 0x31d14a, N, 0xa700f9, 0xc36221, 0xa700fb, 0xc36244]),
        ("stored", vec![0x2b0030, N, 0x31d14a, N, 0x31e852, N, 0xa700f9, 0xc36221, 0xa700fb, 0xc36244]),
        ("computed", vec![N, N, LEAF[0], N, LEAF[2], N]),
        ("split", vec![]),
        ("discard", vec![0x2b0020, N, LEAF[0], N, LEAF[2], N]), // a0 overwritten on both arms
        // Write a1h = 0x4000 before and after a1l, and before a common reload.
        ("high-first", vec![0x2b0040, N, 0x804000, 0xc64264, LEAF[0], N, LEAF[2], N]),
        ("high-last", vec![0x2b0040, N, LEAF[0], N, 0x804000, 0xc64264, LEAF[2], N]),
        ("high-reload", vec![0x2b0020, N, 0x804000, 0xc64264, 0xa700f9, 0xc36221, 0xa700fb, 0xc36244]),
        ("straight", vec![0xa700f9, 0xc36221, 0xa700fb, 0xc36244]),
    ] {
        // Shift and save a1. a2h = r0; if (eq1) goto 0x4a; call 0x60.
        let mut code = vec![0x3e0920, N, 0x31e852, N, 0xb1a280, 0x281c14];
        if case == "straight" { code[4..].fill(N); }
        if case == "split" { code[4..].copy_from_slice(&[0x3150a0, N]); } // *r5 = a0l
        code.extend(call(26));
        code.extend(tail);
        code.extend(RETURN);
        code.resize(32, N);
        code.extend(LEAF);
        code.extend(RETURN);
        let file = write(case, &raw(&code));
        let mut options = RAW.to_vec();
        options.extend(["--define-function", "0x40", "--addr", "0x40", "--define-function", "0x60", "--addr", "0x60", "--option", "protoorder", "cycles"]);
        let (c, h, _) = export(&file, &options);
        std::fs::remove_file(file).unwrap();
        let caller = function(&c, "sub_40");
        assert!(h.contains("undefined6 sub_60("), "{h}");
        if case != "computed" {
            assert_eq!(h.contains("undefined6 sub_40("), matches!(case, "mixed" | "reload" | "straight" | "stored" | "split"), "{case}: {caller}");
        }
        match case {
            "mixed" => {
                let call = caller.lines().find_map(|line| line.split_once(" = sub_60(")).unwrap().0.trim();
                for off in [0, 4] {
                    assert!(caller.contains(&format!("SUB64({call},{off})")), "{caller}");
                }
                assert!(caller.contains("return CONCAT24("), "{caller}");
            }
            "reload" | "straight" => {
                // One word and the long two words below it.
                let result = caller.split_once("return CONCAT24(").unwrap().1;
                for read in ["[-5]", " + -7)"] {
                    assert!(result.contains(read), "{caller}");
                }
            }
            "high-reload" => assert!(caller.contains("0x4000"), "{caller}"),
            "whole-reload" => assert!(caller.contains("// a5h"), "{caller}"),
            "computed" => {
                let result = caller.split_once("return ").unwrap().1;
                assert!(result.contains("a4") && result.contains("a7"), "{caller}");
            }
            "stored" => assert!(caller.contains("return CONCAT24("), "{caller}"),
            "split" => {
                let result = caller.lines().find_map(|line| line.split_once(" = sub_60(")).unwrap().0.trim();
                assert!(caller.contains(&format!("return {result};")), "{caller}");
            }
            _ => assert!(h.contains("unsigned long sub_40("), "{h}"),
        }
    }
}

/// The innermost return leaves a DATA write in its last slot. The middle
/// function can retire it, and can issue a later DATA or EXT write of its own.
#[test]
fn a_nested_call_leaves_only_the_effects_still_in_flight() {
    const STORE: [u32; 2] = [0x3150a0, N]; // *r5 = a0l
    const PORT: [u32; 2] = [0x900000, 0xccc11a]; // (ext)0x46 = a0l
    let mut options = RAW.to_vec();
    for address in ["0x40", "0x4c", "0x60"] {
        options.extend(["--define-function", address, "--addr", address]);
    }
    for operation in [STORE, PORT] {
        for issue in 0..5 {
            let mut code = call(12).to_vec();
            code.resize(8, N);
            code.extend(RETURN);
            code.resize(12, N);
            code.extend(call(20));
            code.extend([0x2bd80a, N]); // return with five filled slots
            code.resize(16 + 2 * issue, N);
            code.extend(operation);
            code.resize(32, N);
            code.extend([0x2bd80a, N]);
            code.resize(42, N);
            code.extend(STORE);
            let file = write("nested-call", &raw(&code));
            let (c, _, _) = export(&file, &options);
            std::fs::remove_file(file).unwrap();
            let outer = function(&c, "sub_40").split_once("sub_4c(").unwrap().1;
            let middle = function(&c, "sub_4c").split_once("sub_60(").unwrap().1;
            assert_eq!(middle.matches("*pendingYoungA = pendingYoungV;").count(), 1, "{middle}");
            let expected = match (operation, issue) {
                (STORE, 3) => "*pendingReadyA = pendingReadyV;",
                (STORE, 4) => "*pendingYoungA = pendingYoungV;",
                (PORT, 2) => "ext_write(0x046,pendingExtReadyV);",
                (PORT, 3) => "ext_write(0x046,pendingExtMiddleV);",
                (PORT, 4) => "ext_write(0x046,pendingExtYoungV);",
                _ => {
                    assert!(!outer.contains("pending"), "{outer}");
                    continue;
                }
            };
            assert_eq!(outer.matches(expected).count(), 1, "{outer}");
            assert_eq!(outer.matches("*pending").count() + outer.matches("ext_write(").count(), 1, "{outer}");
        }
    }
}

// 0x40 sets only a0l and calls 0x48, which also reads a0h.
fn forwards_a_half() -> Vec<u32> {
    [&SEVEN[..], &call(6), &RETURN, &[N, N], &ADD_HALVES, &RETURN].concat()
}

/// In address order the call was printed before anything knew the second
/// argument, and disagreed with the prototype printed beside it.
#[test]
fn a_whole_export_passes_what_its_callee_reads() {
    let code = forwards_a_half();
    let mut seen = Vec::new();
    for (name, bytes, options) in
        [("calls-ieee", ieee695(&code), &[][..]), ("calls-tiof", tiof(&code), &[]), ("calls-raw", raw(&code), &RAW)]
    {
        let file = write(name, &bytes);
        let (c, h, err) = export(&file, options);
        let passed = arguments(function(&c, "sub_40").split_once('{').unwrap().1, "sub_48");
        assert_eq!(arguments(&h, "sub_48").len(), 2, "{name}: {h}");
        assert_eq!(passed.len(), 2, "{name}: {c}");
        assert_eq!(passed[0], "7", "{name}: {c}");
        assert!(!err.contains("no call graph"), "{name}: {err}");
        seen.push((c, h));
        std::fs::remove_file(file).unwrap();
    }
    // The three files hold the same words at the same addresses.
    assert_eq!(seen[0], seen[2]);
    assert_eq!(seen[1], seen[2]);
}

/// 0x40 reads what 0x48 returns, which 0x48 only passes on from 0x50. In
/// address order 0x48 was declared `void` and its result was still used.
#[test]
fn a_wrapper_returns_what_its_callers_read() {
    const INCREMENT: [u32; 2] = [0xa1ac20, N]; // a0l = inc(a0l)
    let code = [&call(8)[..], &INCREMENT, &RETURN, &[N, N], &call(8), &RETURN, &[N, N, N, N], &SEVEN, &RETURN].concat();
    for (name, bytes) in [("wrapper-ieee", ieee695(&code)), ("wrapper-tiof", tiof(&code))] {
        let file = write(name, &bytes);
        let (c, h, _) = export(&file, &[]);
        for callee in ["sub_48", "sub_50"] {
            assert!(h.contains(&format!("int {callee}(void);")), "{name}: {h}");
        }
        let body = function(&c, "sub_48");
        assert!(body.contains(" sub_50();") && body.contains("return ") && !body.contains("\n  sub_50();"), "{name}: {c}");
        std::fs::remove_file(file).unwrap();
    }
}

/// `long g(long x) { return h(x); }` keeps `x` in its frame and has the code of
/// `void g(long x) { h(x); }`. Only a caller that uses all of a0 tells them apart.
#[test]
fn a_caller_decides_whether_a_framed_wrapper_returns_a_long() {
    // link(r7, -3); *(long *)(r7 - 1) = a0; two empty issues; a0 = *(long *)(r7 - 1)
    const ENTER: [u32; 8] = [0xbffffd, 0xc6029f, 0x8800ff, 0xc3619e, 0xabec00, N, 0xa700ff, 0xc36221];
    const LEAVE: [u32; 2] = [0x2c580e, N];
    const STORE: [u32; 2] = [0x880002, 0xc361e2]; // *(long *)2 = a0
    const LOAD: [u32; 2] = [0xb80000, 0xc36221]; // a0 = *(long *)0
    let program = |after: &[u32]| {
        let caller = [&ENTER[..], &call(6 + after.len() as i32), after, &LEAVE, &RETURN].concat();
        let wrapper = 0x40 + caller.len();
        ([&caller[..], &ENTER, &call(6), &LEAVE, &RETURN, &LOAD, &RETURN].concat(), wrapper)
    };
    for (name, after, stated, returns) in [
        ("long-used", &STORE[..], false, true),
        ("long-ignored", &[], false, false),
        ("long-overwritten", &SEVEN, false, false),
        ("long-stated-void", &STORE, true, false),
    ] {
        let (code, wrapper) = program(after);
        let file = write(name, &ieee695(&code));
        let fact = format!("prototype {wrapper:#x} void sub_{wrapper:x}(long a0)");
        let options: &[&str] = if stated { &["--assert-strict", "--assert", &fact] } else { &[] };
        let (c, h, _) = export(&file, options);
        let ty = if returns { "long" } else { "void" };
        let line = h.lines().map(|l| l.trim_start_matches("unsigned ")).find(|l| l.contains(&format!(" sub_{wrapper:x}("))).unwrap();
        assert!(line.starts_with(&format!("{ty} sub_")) && line.ends_with("long a0);"), "{name}: {h}\n{c}");
        assert_eq!(function(&c, &format!("sub_{wrapper:x}")).contains("return "), returns, "{name}: {c}");
        std::fs::remove_file(file).unwrap();
    }
}

/// `double g(void) { return h(); }` has the code of `void g(void) { h(); }` too. A caller
/// that uses a1 as well as a0 gets the whole value. One that uses a0 alone takes that
/// part of it: `g` hands on all that `h` returns without being asked.
#[test]
fn a_caller_decides_whether_a_wrapper_returns_both_registers() {
    const STORE: [u32; 2] = [0x880002, 0xc361e2]; // *(long *)2 = a0
    const STORE_HIGH: [u32; 2] = [0x890006, 0xc361e2]; // *(long *)6 = a1
    const LOAD: [u32; 6] = [0xb80000, 0xc36221, 0xb1820e, N, 0x319212, N]; // a0 = *(long *)0; a1l = 7; a1h = 9
    const STORE_WORD: [u32; 2] = [0x910005, 0xc3608e]; // *(r3+5) = a1l
    for (name, second, size) in [("both-registers", STORE_HIGH, 8), ("a-word-more", STORE_WORD, 6), ("one-register", [N, N], 8)] {
        // Without a1h, h returns 48 bits.
        let leaf = if size == 6 { [&LOAD[..4], &[N, N]].concat() } else { LOAD.to_vec() };
        let code = [&call(8)[..], &STORE, &second, &RETURN, &call(4), &RETURN, &leaf, &RETURN].concat();
        let file = write(name, &ieee695(&code));
        let (c, h, _) = export(&file, &[]);
        let line = h.lines().find(|l| l.contains(" sub_48(")).unwrap_or_else(|| panic!("{h}"));
        let returned = match line.split(' ').next().unwrap() {
            "undefined8" | "xunknown8" => 8,
            "undefined6" => 6,
            "void" => 0,
            _ => 4,
        };
        assert_eq!(returned, size, "{name}: {h}\n{c}");
        assert_eq!(function(&c, "sub_48").matches("return ").count(), 1, "{name}: {c}");
        // Nothing that the caller stores comes from a local without a value.
        let caller = function(&c, "sub_40");
        for local in caller.lines().filter_map(|l| l.trim().split_once("; // a1").and_then(|(l, _)| l.split_whitespace().last())) {
            assert!(caller.contains(&format!("{local} = ")), "{name}: {c}");
        }
        std::fs::remove_file(file).unwrap();
    }
}

/// Each call is evidence of its own, in either order: one that uses the long, one that
/// uses a word, and one that uses nothing.
#[test]
fn each_call_of_a_wrapper_is_evidence_of_its_own() {
    const ENTER: [u32; 8] = [0xbffffd, 0xc6029f, 0x8800ff, 0xc3619e, 0xabec00, N, 0xa700ff, 0xc36221];
    const LEAVE: [u32; 2] = [0x2c580e, N];
    const STORE: [u32; 2] = [0x880002, 0xc361e2]; // *(long *)2 = a0
    const WORD: [u32; 2] = [0x3150a0, N]; // *r5 = a0l
    const LOAD: [u32; 2] = [0xb80000, 0xc36221]; // a0 = *(long *)0
    for (name, first, second, ty) in [
        ("long-then-word", &STORE[..], &WORD[..], "long"),
        ("word-then-long", &WORD, &STORE, "long"),
        ("ignored-then-word", &LOAD, &WORD, "int"),
        ("word-then-ignored", &[WORD, LOAD].concat(), &[], "int"),
    ] {
        let tail = 4 + second.len() as i32;
        let caller =
            [&ENTER[..], &call(4 + first.len() as i32 + tail), first, &call(2 + tail), second, &LEAVE, &RETURN].concat();
        let code = [&caller[..], &ENTER, &call(6), &LEAVE, &RETURN, &LOAD, &RETURN].concat();
        let file = write(name, &ieee695(&code));
        let (c, h, _) = export(&file, &[]);
        let wrapper = format!("sub_{:x}", 0x40 + caller.len());
        assert!(h.contains(&format!("{ty} {wrapper}(")), "{name}: {h}\n{c}");
        std::fs::remove_file(file).unwrap();
    }
}

/// One function only lets the result of the wrapper drift into its next call,
/// another stores it. Whichever is decompiled first, the wrapper returns a long.
#[test]
fn a_caller_that_ignores_a_result_does_not_hide_one_that_uses_it() {
    const ENTER: [u32; 8] = [0xbffffd, 0xc6029f, 0x8800ff, 0xc3619e, 0xabec00, N, 0xa700ff, 0xc36221];
    const LEAVE: [u32; 2] = [0x2c580e, N];
    const STORE: [u32; 2] = [0x880002, 0xc361e2]; // *(long *)2 = a0
    const LOAD: [u32; 2] = [0xb80000, 0xc36221]; // a0 = *(long *)0
    const SINK: [u32; 2] = [0x880006, 0xc361e2]; // *(long *)6 = a0
    // Two callers of 6 words, the wrapper at 12, what it calls at 26, the sink at 30.
    let caller = |used: bool, at: i32| {
        let next = if used { STORE } else { call(30 - at - 2) };
        [call(12 - at), next, RETURN].concat()
    };
    for used_first in [false, true] {
        let code = [
            &caller(used_first, 0)[..],
            &caller(!used_first, 6),
            &ENTER,
            &call(6),
            &LEAVE,
            &RETURN,
            &LOAD,
            &RETURN,
            &SINK,
            &RETURN,
        ]
        .concat();
        let file = write(&format!("two-callers-{used_first}"), &ieee695(&code));
        let (c, h, _) = export(&file, &[]);
        assert!(h.contains("long sub_4c("), "used first: {used_first}: {h}\n{c}");
        std::fs::remove_file(file).unwrap();
    }
}

/// Two functions call each other twice, and what the first call leaves in a0 is passed
/// to the second. If either compares it, both return what they leave there: the
/// argument, or what the last call returned. If neither does, nothing uses it, both
/// are `void`, and no call has a result. The first function is decompiled before
/// anything is known of the second.
#[test]
fn a_cycle_returns_a_value_only_if_it_uses_it() {
    // cmp(a0, a2) or cmp(a1, a2); if (lt1) return {5}
    let early = |used: bool| [if used { 0x209d04 } else { 0x209d14 }, N, 0x2be095, N];
    // Two functions of 20 words.
    let half = |used: bool, other: i32| {
        [&early(used)[..], &[N; 10], &call(other - 14), &call(other - 16), &RETURN].concat()
    };
    for (first, second) in [(true, true), (true, false), (false, true), (false, false)] {
        let code = [half(first, 20), half(second, -20)].concat();
        let file = write(&format!("cycle-{first}-{second}"), &ieee695(&code));
        let (c, h, _) = export(&file, &["--option", "protoorder", "cycles"]);
        for (name, callee) in [("sub_40", "sub_54"), ("sub_54", "sub_40")] {
            let returns = !h.contains(&format!("void {name}("));
            assert_eq!(returns, first || second, "{first} {second}: {h}\n{c}");
            let body = function(&c, name);
            let results = body.matches(&format!(" = {callee}(")).count();
            let calls = body.lines().filter(|l| l.split("//").next().unwrap().contains(&format!("{callee}("))).count();
            assert_eq!((results, calls), (if returns { 2 } else { 0 }, 2), "{first} {second}: {c}");
            assert_eq!(body.contains("return;"), !returns, "{first} {second}: {c}");
        }
        std::fs::remove_file(file).unwrap();
    }
}

/// `a0 += a1` on all 40 bits, and then the guard byte of the sum: a function whose
/// result depends on the bytes above both of its arguments.
const SUM_GUARD: [u32; 6] = [0x930c02, N, 0xbe00c0, N, 0x2bd800, N];

/// The caller passes the byte that its own code left above the argument: 0xff behind
/// `a1 = -0x8000; a1 <<= 16`, and 0 behind the same with 0x4000. The long is
/// positive in neither or both, so its sign does not tell. What it did not
/// write comes from its own caller.
#[test]
fn a_caller_sets_the_guard_bytes_that_its_callee_reads() {
    for (name, word, byte) in [("guard-ff", 0x808000, "0xff"), ("guard-zero", 0x804000, "0")] {
        for callee_first in [false, true] {
            // a1 = word; a1 <<= 16; call; return
            let load = [word, 0xc64224, 0x3e0920, N];
            let caller = |offset: i32| [&load[..], &call(offset), &RETURN].concat();
            let code = if callee_first {
                [&SUM_GUARD[..], &caller(-10)].concat()
            } else {
                [&caller(4)[..], &SUM_GUARD].concat()
            };
            let file = write(name, &raw(&code));
            let entries: [&str; 2] = if callee_first { ["0x40", "0x46"] } else { ["0x40", "0x48"] };
            let (caller, callee) = if callee_first { ("sub_46", "sub_40") } else { ("sub_40", "sub_48") };
            let options = [&RAW[..], &["--entry", entries[0], "--entry", entries[1]]].concat();
            let (c, _, _) = export(&file, &options);
            let body = function(&c, caller);
            let set = body.find(&format!("\n  entryGuard1 = {byte};\n")).unwrap_or_else(|| panic!("{c}"));
            let passed = body.find("\n  entryGuard0 = ").unwrap_or_else(|| panic!("{c}"));
            let called = body.find(&format!("{callee}(")).unwrap_or_else(|| panic!("{c}"));
            let taken = body.find(" = entryGuard0 & 0xff;").unwrap_or_else(|| panic!("{c}"));
            assert!(taken < passed && set < called && passed < called, "{c}");
            std::fs::remove_file(file).unwrap();
        }
    }
}

/// A function that only passes a guard byte on does not take a long for that. It
/// passes a0l as a word, and its callee reads the byte above.
#[test]
fn a_guard_byte_that_is_passed_on_does_not_widen_the_argument() {
    // *5 = a0l; call; return, and in the callee a0 <<= -32; *r5 = a0l; return
    let caller = [&[0x3150a0, N][..], &call(4), &RETURN].concat();
    let callee = [0xbe00c0, N, 0x3150a0, N, 0x2bd800, N];
    let file = write("guard-passed", &raw(&[&caller[..], &callee].concat()));
    let (c, _, _) = export(&file, &[&RAW[..], &["--entry", "0x40", "--entry", "0x46"]].concat());
    let body = function(&c, "sub_40");
    assert!(body.contains("\n  entryGuard0 = "), "{c}");
    let head = body.trim_start().lines().next().unwrap();
    assert!(!head.contains("long a0"), "{c}");
    std::fs::remove_file(file).unwrap();
}

/// Every call sets the bytes again. The byte above the result of a call is the one that
/// the callee left there. The callee leaves a1 alone, so its byte is still the caller's
/// own.
#[test]
fn each_call_sets_the_guard_bytes() {
    // clr(a0); call; clr(a0); call; call; return
    let clear = [0x2d8800, N];
    let code = [&clear[..], &call(10), &clear, &call(6), &call(4), &RETURN, &SUM_GUARD].concat();
    let file = write("guard-nested", &raw(&code));
    let (c, _, _) = export(&file, &[&RAW[..], &["--entry", "0x40", "--entry", "0x4c"]].concat());
    let body = function(&c, "sub_40");
    assert_eq!(body.matches("\n  entryGuard0 = 0;\n").count(), 2, "{c}");
    assert_eq!(body.matches("\n  entryGuard0 = resultGuard0 & 0xff;\n").count(), 1, "{c}");
    assert_eq!(body.matches("\n  entryGuard1 = ").count(), 3, "{c}");
    assert!(!body.contains("not known"), "{c}");
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_conditional_branch_consumes_the_flags_left_by_a_void_helper() {
    // call 0x48; if (eq1) skip the store; return. The helper tests A0L.
    let code = [&call(8)[..], &[0x281c10, N, 0x900005, 0xc3608e], &RETURN, &[0x6a0200, N], &RETURN].concat();
    let file = write("status-result", &raw(&code));
    let options = ["--entry", "0x48", "--assert-strict", "--assert", "prototype 0x48 void sub_48(int x)"];
    let (c, _, _) = export(&file, &[&RAW[..], &options].concat());
    std::fs::remove_file(file).unwrap();
    assert!(function(&c, "sub_48").contains("resultEst = "), "{c}");
    let caller = function(&c, "sub_40");
    let (_, after) = caller.split_once("sub_48(").unwrap_or_else(|| panic!("{c}"));
    assert!(after.contains("resultEst") && after.contains("if (") && !caller.contains("callEst("), "{c}");
    assert!(!caller.contains("EST is read after this call and not known"), "{c}");
}

/// A stated long omits the carry. The next call still consumes that byte, even
/// when the producer returns through a typed wrapper.
#[test]
fn a_typed_wrapper_forwards_the_guard_to_the_next_call() {
    // testbit(a0,15); if (eq1) skip the call and return the input.
    let wrapper = [0x30f01e, N, 0x281c18, N];
    let code = [&call(6)[..], &call(16), &RETURN, &wrapper, &call(4), &RETURN, &[0x930c02, N], &RETURN, &SUM_GUARD].concat();
    let file = write("typed-guard", &raw(&code));
    let options = [
        "--entry", "0x46", "--entry", "0x4e", "--entry", "0x52", "--assert-strict",
        "--assert", "prototype 0x46 long sub_46(long a,long b)", "--assert", "prototype 0x4e long sub_4e(long a,long b)",
    ];
    let (c, _, _) = export(&file, &[&RAW[..], &options].concat());
    std::fs::remove_file(file).unwrap();
    assert!(!c.contains("resultGuard0 is not set here"), "{c}");
    assert!(function(&c, "sub_4e").contains("resultGuard0 = "), "{c}");
    assert!(function(&c, "sub_40").contains("entryGuard0 = resultGuard0 & 0xff;"), "{c}");
}

/// In the same cycle one function calls `(*a5)` behind its first call. Nothing says what
/// that reads, so nothing there is set to 0.
#[test]
fn what_an_unresolved_call_gets_is_never_taken_for_unused() {
    // cmp(a1, a2); if (lt1) return {5}
    let early = [0x209d14, N, 0x2be095, N];
    for unresolved_first in [true, false] {
        let half = |unresolved: bool, other: i32| {
            let last = if unresolved { CALL_A5 } else { call(other - 16) };
            [&early[..], &[N; 10], &call(other - 14), &last, &RETURN].concat()
        };
        let code = [half(unresolved_first, 20), half(!unresolved_first, -20)].concat();
        let file = write(&format!("cycle-unresolved-{unresolved_first}"), &ieee695(&code));
        let (c, _, _) = export(&file, &["--option", "protoorder", "cycles"]);
        for (name, unresolved) in [("sub_40", unresolved_first), ("sub_54", !unresolved_first)] {
            assert!(!unresolved || !function(&c, name).contains("so 0 is passed"), "{name}: {c}");
            // Each call passes what the other function takes, whichever was first.
            let other = if name == "sub_40" { "sub_54" } else { "sub_40" };
            for call in function(&c, name).lines().filter(|l| l.contains(&format!("{other}("))) {
                assert!(!call.contains(&format!("{other}()")), "{name}: {c}");
            }
        }
        std::fs::remove_file(file).unwrap();
    }
}

/// The caller reads the byte above a result: `a0 = a0 + a1` on all 40 bits leaves the
/// carry there, not the sign. The function that computes it sets the byte ahead of its
/// return, the caller reads it behind the call, and a function between them passes it
/// on. One that uses a word of the result needs none of this. A store of the whole long can,
/// as the mode may halve or limit it.
#[test]
fn a_caller_reads_the_guard_byte_that_a_result_has() {
    let (sum, guard) = ([0x930c02, N], [0xbe00c0, N]);
    const WORD: [u32; 2] = [0x3150a0, N]; // *r5 = a0l
    for reads in [true, false] {
        for between in [false, true] {
            for caller_first in [true, false] {
                let last = if reads { guard } else { WORD };
                let leaf = [&sum[..], &RETURN].concat();
                let wrapper = |to: i32| [call(to), RETURN].concat();
                let caller = |to: i32| [&call(to)[..], &last, &RETURN].concat();
                // The words of the caller, the function between and the leaf.
                let (code, at) = match (caller_first, between) {
                    (true, true) => ([caller(6), wrapper(4), leaf].concat(), [0, 6, 10]),
                    (true, false) => ([caller(6), leaf].concat(), [0, 6, 6]),
                    (false, true) => ([leaf, wrapper(-4), caller(-4)].concat(), [8, 4, 0]),
                    (false, false) => ([leaf, caller(-4)].concat(), [4, 0, 0]),
                };
                let file = write("result-guard", &raw(&code));
                let entries: Vec<String> = at.iter().map(|at| format!("{:#x}", 0x40 + at)).collect();
                let entries: Vec<&str> = entries.iter().flat_map(|at| ["--entry", at.as_str()]).collect();
                let (c, _, _) = export(&file, &[&RAW[..], &entries].concat());
                let body = |i: usize| function(&c, &format!("sub_{:x}", 0x40 + at[i])).to_owned();
                let case = format!("{reads} {between} {caller_first}: {c}");
                let (caller, leaf) = (body(0), body(2));
                assert!(!c.contains("not known"), "{case}");
                if !reads {
                    assert!(!c.contains("resultGuard"), "{case}");
                } else {
                    assert!(leaf.contains("\n  resultGuard0 = "), "{case}");
                    let called = caller.find(&format!("sub_{:x}(", 0x40 + at[1])).unwrap_or_else(|| panic!("{case}"));
                    let read = caller.rfind("resultGuard0").unwrap_or_else(|| panic!("{case}"));
                    assert!(called < read, "{case}");
                    // The function between has the byte in the same variable already.
                    let between = body(1);
                    assert!(between.contains("\n  resultGuard0 &= 0xff;") || at[1] == at[2], "{case}");
                }
                std::fs::remove_file(file).unwrap();
            }
        }
    }
}

/// Nothing tells what `(*a5)` leaves above its result. The next statement asks for it, so
/// that no local without a value is read. A copy of `lc` behind the call comes later.
#[test]
fn the_guard_byte_behind_an_unknown_call_is_asked_for() {
    const PUSH_LC: [u32; 2] = [0xb027c8, N];
    for between in [&[][..], &PUSH_LC] {
        let code = [&CALL_A5[..], between, &[0xbe00c0, N], &RETURN].concat();
        let file = write("result-guard-unknown", &raw(&code));
        let (c, _, _) = export(&file, &RAW);
        assert!(c.contains("Bits 39 to 32 of a0 are read after this call and not known"), "{c}");
        assert!(!c.contains("resultGuard0"), "{c}");
        assert_eq!(c.matches("callGuard0()").count(), 1, "{c}");
        let lines: Vec<&str> = c.lines().map(str::trim).collect();
        let asked = lines.iter().position(|line| line.contains("callGuard0()")).unwrap();
        assert!(lines[asked].starts_with('v') && lines[asked - 1].contains("(*"), "{c}");
        std::fs::remove_file(file).unwrap();
    }
}

#[test]
fn an_indirect_result_passed_to_a_guard_reader_needs_a_provider() {
    let code = [&CALL_A5[..], &call(4), &RETURN, &[0xbe00c0, N], &RETURN].concat();
    let file = write("indirect-guard-argument", &raw(&code));
    let (c, _, _) = export(&file, &[&RAW[..], &["--entry", "0x46"]].concat());
    std::fs::remove_file(file).unwrap();
    let caller = function(&c, "sub_40");
    assert!(caller.contains("callGuard0()"), "{c}");
    assert!(caller.contains("\n  entryGuard0 = "), "{c}");
    assert!(!caller.contains("entryGuard0 is not set"), "{c}");
}

/// `if (x < y) return; g = h;` leaves the argument in a0 on one path and `h` on the
/// other. The second call compares what the first one left, so the C returns it.
#[test]
fn a_leftover_that_live_code_uses_is_returned() {
    // link(r7, -3); *(long *)(r7 - 1) = a0; two empty issues; a0 = *(long *)(r7 - 1)
    let enter = [0xbffffd, 0xc6029f, 0x8800ff, 0xc3619e, 0xabec00, N, 0xa700ff, 0xc36221];
    let leave = [0x2c580e, N];
    // cmp(a0, a2); if (lt1) return {5}
    let early = [0x209d04, N, 0x2be095, N];
    // a0 = *(long *)0; *(long *)6 = a0
    let scratch = [0xb80000, 0xc36221, 0x880006, 0xc361e2];
    let code = [&enter[..], &call(8), &call(6), &leave, &RETURN, &early, &[N; 12], &scratch, &RETURN].concat();
    let file = write("leftover", &ieee695(&code));
    let (c, h, _) = export(&file, &[]);
    assert!(h.contains("long sub_50(long"), "{h}\n{c}");
    assert!(function(&c, "sub_50").contains("return a0;"), "{c}");
    assert!(function(&c, "sub_40").contains(" = sub_50("), "{c}");
    std::fs::remove_file(file).unwrap();
}

// r5 = load(a0l, lin); two empty issues; a0l = *r5 + a0h; return
const LOAD_AT_A0L: [u32; 6] = [0xac0280, N, 0xabec00, 0x10860a, 0x2bd800, N];

/// `int f(unsigned at, int b) { return *(int *)at + b; }`: an address in a0l is
/// a number. As `int *` it would arrive in r0.
#[test]
fn an_address_in_an_accumulator_stays_a_number() {
    // a0h = 3 || push(r6); r6 == r0; a0l = r6; call f; a0l += *r6 || pop(r6); return
    let before = [0x319006, 0x30270c, 0xac3980, 0x31a00c];
    let after = [0x90840c, 0x30260c];
    let code = [&before[..], &call(6), &after, &RETURN, &LOAD_AT_A0L].concat();
    let file = write("address-word", &ieee695(&code));
    let (c, h, _) = export(&file, &[]);
    let taken = arguments(&h, "sub_4a");
    assert!(taken.len() == 2 && taken.iter().all(|a| !a.contains('*')), "{h}\n{c}");
    let passed = function(&c, "sub_40").split_once('{').unwrap().1;
    assert!(passed.contains("sub_4a((unsigned int)a0,3)"), "{c}");
    std::fs::remove_file(file).unwrap();
}

/// `return *p * 3 + *(int *)at;`: r0 is a pointer, a0l a number, both read.
#[test]
fn a_pointer_beside_an_address_in_an_accumulator() {
    let code = [0xb1a680, 0x2c0280, 0x8f0003, 0xb08ab5, 0xabec00, 0x10848a, 0x2bd800, N];
    let file = write("address-beside", &ieee695(&code));
    let (c, h, _) = export(&file, &[]);
    let taken = arguments(&h, "sub_40");
    assert!(taken.len() == 2 && taken[0].contains('*') && !taken[1].contains('*'), "{h}\n{c}");
    std::fs::remove_file(file).unwrap();
}

/// The caller's word becomes the pointer that the callee takes in r0.
#[test]
fn a_number_is_cast_for_a_pointer_parameter() {
    // r0 = load(a0l, lin) || a0l = 3; call f; a0l += 1 || return. f: a0l += *r0 || return
    let code = [&[0xac0000, 0x318006][..], &call(6), &[0xa1ac20, 0x2bd800, N, N], &[0x908400, 0x2bd800]].concat();
    let file = write("address-back", &ieee695(&code));
    let (c, h, _) = export(&file, &[]);
    assert!(arguments(&h, "sub_48")[0].contains('*'), "{h}\n{c}");
    assert!(!arguments(&h, "sub_40")[0].contains('*'), "{h}\n{c}");
    assert!(function(&c, "sub_40").contains("sub_48((int *)a0,3)"), "{c}");
    std::fs::remove_file(file).unwrap();
}

/// A call through a pointer has no callee to state its list. The argument and
/// the type given to the target agree on the register.
#[test]
fn an_indirect_call_passes_an_address_in_an_accumulator() {
    // h = i & 1 ? 0x5c : 0x62; h((unsigned)p, 3) + *p
    let caller = [
        0x8f0001, 0xe64242, 0x6a0200, 0x30270c, 0xb0275a, 0x30378a, 0x281c20, N, 0x80005c, 0xc64254, 0x800000, 0xc64274,
        0x2b0030, N, 0x800062, 0xc64254, 0x800000, 0xc64274, 0x319006, 0x2c3980, 0xb1a00c, 0x2bcb50, 0x90840c, 0x30338a,
        0xb0265a, 0x30260c, 0x2bd800, N,
    ];
    let subtract = [0xac0280, N, 0xabec00, 0x04860a, 0x2bd800, N];
    let code = [&caller[..], &LOAD_AT_A0L, &subtract].concat();
    let file = write("address-indirect", &raw(&code));
    let (c, _, _) = export(&file, &RAW);
    let body = function(&c, "sub_40");
    assert!(body.contains("(*)(unsigned int,unsigned int))") && body.contains(")((unsigned int)a0,3)"), "{c}");
    std::fs::remove_file(file).unwrap();
}

/// A stated prototype is the user's, whatever register the body reads.
#[test]
fn a_stated_pointer_parameter_is_kept() {
    let file = write("address-stated", &ieee695(&LOAD_AT_A0L));
    let (c, h, _) = export(&file, &["--assert", "prototype sub_40 int sub_40(int *p, int b)"]);
    assert!(h.contains("int sub_40(int *p,int b);"), "{h}\n{c}");
    std::fs::remove_file(file).unwrap();
}

/// A selection passes what a callee it leaves out reads, and neither declares nor
/// prints that callee.
#[test]
fn a_selection_reads_an_unselected_callee_without_printing_it() {
    // 0x4c is a second function to select.
    let code = [forwards_a_half(), RETURN.to_vec()].concat();
    for (name, bytes) in [("select-ieee", ieee695(&code)), ("select-tiof", tiof(&code))] {
        let file = write(name, &bytes);
        let (c, h, _) = export(&file, &["--addr", "0x40"]);
        assert_eq!(arguments(&c, "sub_48"), ["7", "a1"], "{name}: {c}");
        assert!(!h.contains("sub_48") && !c.contains("// Function: sub_48"), "{name}: {h}\n{c}");
        let (c, _, _) = export(&file, &["--addr", "0x40", "--option", "protoorder", "off"]);
        assert_eq!(arguments(&c, "sub_48"), ["7"], "{name}: {c}");
        let ordered = ["--define-function", "0x4c", "--addr", "0x40", "--addr", "0x4c", "--option", "protoorder", "cycles"];
        let (c, _, _) = export(&file, &ordered);
        assert_eq!(arguments(&c, "sub_48"), ["7", "a1"], "{name}: {c}");
        // Named, the option orders a selection, for which it needs the graph.
        let named = ["--addr", "0x40", "--addr", "0x48", "--option", "protoorder", "cycles"];
        let (c, _, err) = export(&file, &named);
        assert_eq!(arguments(function(&c, "sub_40").split_once('{').unwrap().1, "sub_48").len(), 2, "{name}: {c}");
        assert!(!err.contains("no call graph"), "{name}: {err}");
        std::fs::remove_file(file).unwrap();
    }
}

/// 0x40 calls 0x48, 0x48 calls 0x40 back, and 0x4c calls itself.
#[test]
fn recursion_finishes_and_keeps_every_call() {
    let code = [&call(8)[..], &call(10), &RETURN, &[N, N], &call(-8), &RETURN, &call(0), &RETURN].concat();
    for (name, bytes) in [("cycle-ieee", ieee695(&code)), ("cycle-tiof", tiof(&code))] {
        let file = write(name, &bytes);
        let (c, _, err) = export(&file, &[]);
        for (caller, callee) in [("sub_40", "sub_48"), ("sub_48", "sub_40"), ("sub_4c", "sub_4c")] {
            let body = function(&c, caller).split_once('{').unwrap().1;
            assert!(body.contains(&format!("{callee}(")), "{name}: {caller} -> {callee}\n{c}");
        }
        assert!(!err.contains("no call graph"), "{name}: {err}");
        std::fs::remove_file(file).unwrap();
    }
}

/// The arguments of every `name(` in `text`, casts included.
fn every_call(text: &str, name: &str) -> Vec<Vec<String>> {
    text.match_indices(&format!("{name}("))
        .map(|(at, found)| {
            let (mut depth, mut list) = (0, vec![String::new()]);
            for c in text[at + found.len()..].chars() {
                match c {
                    ')' if depth == 0 => break,
                    ',' if depth == 0 => {
                        list.push(String::new());
                        continue;
                    }
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                list.last_mut().unwrap().push(c);
            }
            list
        })
        .collect()
}

const ADD_POINTEE: [u32; 2] = [0x908400, N]; // a0l += *r0

/// 0x40 calls `outer` at 0x50, whose first four words are `head`. `outer` then
/// sets a0h = 3, calls `inner` at 0x5a if `back`, and returns. `inner` tests its
/// a0h and calls `outer` twice, setting r0 and a0l alone. 0x7a is a0l + a0h.
fn partners(head: &[u32], back: bool) -> Vec<u32> {
    // Loads that a caller or callee left in flight land before r0 = 0x50; a0l = 1.
    const SET_TWO: [u32; 12] = [N, N, N, N, N, N, N, N, 0x800050, 0xc64280, 0xb18002, N];
    const TEST: [u32; 2] = [0xea2310, 0x281c74]; // a0h |= a0h; if (eq1) goto 0x78
    assert_eq!(head.len(), 4);
    let call_inner = if back { call(4) } else { [N, N] };
    let root = [&SET_TWO[..], &call(4), &RETURN].concat();
    let outer = [head, &[0xb19006, N], &call_inner, &RETURN].concat();
    let inner = [&TEST[..], &SET_TWO, &call(-24), &SET_TWO, &call(-38), &RETURN].concat();
    [root, outer, inner, ADD_HALVES.to_vec(), RETURN.to_vec()].concat()
}

/// How many arguments the declaration of `outer` has, and each call in `inner`.
fn partner_counts(name: &str, code: &[u32], options: &[&str]) -> (usize, Vec<usize>, String) {
    let file = write(name, &raw(code));
    let (c, h, err) = export(&file, &[&RAW[..], options].concat());
    std::fs::remove_file(file).unwrap();
    assert!(!err.contains("no call graph"), "{name}: {err}");
    let calls = every_call(function(&c, "sub_5a").split_once('{').unwrap().1, "sub_50");
    (arguments(&h, "sub_50").len(), calls.iter().map(Vec::len).collect(), format!("{name}: {h}\n{c}"))
}

/// `inner` is decompiled before `outer` has stated its list, and its own a0h was
/// passed as a third argument.
#[test]
fn a_cycle_member_passes_what_its_later_partner_takes() {
    let head = [ADD_POINTEE, [N, N]].concat();
    let (taken, passed, text) = partner_counts("cycle-extra", &partners(&head, true), &[]);
    assert_eq!((taken, passed), (2, vec![2, 2]), "{text}");
    // Without the call back, `outer` is stated first and nothing is redone.
    let (taken, passed, text) =
        partner_counts("cycle-none", &partners(&head, false), &["--define-function", "0x5a"]);
    assert_eq!((taken, passed), (2, vec![2, 2]), "{text}");
}

/// `outer` reads a0h, itself or through the function it hands it on to. `inner`
/// has it only at its first call.
#[test]
fn a_cycle_member_keeps_an_argument_its_partner_uses() {
    for (name, second) in [("cycle-reads", ADD_HALVES), ("cycle-forwards", call(40))] {
        let head = [ADD_POINTEE, second].concat();
        let (taken, passed, text) = partner_counts(name, &partners(&head, true), &[]);
        assert_eq!((taken, passed[0]), (3, 3), "{text}");
    }
}

/// A declared list is the user's, whatever the body of `outer` reads.
#[test]
fn a_declared_partner_keeps_its_declared_arguments() {
    let head = [ADD_POINTEE, [N, N]].concat();
    let options = ["--assert", "prototype sub_50 int sub_50(int *p, int b, int c)"];
    let (taken, passed, text) = partner_counts("cycle-declared", &partners(&head, true), &options);
    assert_eq!((taken, passed), (3, vec![3, 3]), "{text}");
}

/// A variadic list says nothing about the words after its named parameters.
#[test]
fn a_variadic_partner_keeps_its_unnamed_arguments() {
    let head = [ADD_POINTEE, [N, N]].concat();
    let options = ["--assert", "prototype sub_50 int sub_50(int *p, ...)"];
    let (_, passed, text) = partner_counts("cycle-variadic", &partners(&head, true), &options);
    assert!(text.contains("sub_50(int *p,...)") && passed.len() == 2 && passed.iter().all(|&n| n >= 2), "{text}");
}

/// The arguments of the calls to `outer` in `text`, a function of `partners`.
fn passed_to_outer(name: &str, code: &[u32], options: &[&str], caller: &str) -> (Vec<String>, Vec<Vec<String>>, String) {
    let file = write(name, &raw(code));
    let (c, h, _) = export(&file, &[&RAW[..], options].concat());
    std::fs::remove_file(file).unwrap();
    let calls = every_call(function(&c, caller).split_once('{').unwrap().1, "sub_50");
    (arguments(&h, "sub_50"), calls, format!("{name}: {h}\n{c}"))
}

const INCREMENT: [u32; 2] = [0xa1ac20, N]; // a0l = inc(a0l)

/// 0x40 has a pointer in r0 when it calls 0x50, which takes a0l alone.
#[test]
fn a_pointer_the_callee_leaves_out_is_not_passed() {
    let code = partners(&[INCREMENT, [N, N]].concat(), false);
    let (taken, passed, text) = passed_to_outer("pointer-extra", &code, &[], "sub_40");
    assert_eq!((taken.len(), passed), (1, vec![vec!["1".to_string()]]), "{text}");
    // The same call where 0x50 loads through r0, or hands it to 0x7a, which does.
    let mut hands_on = partners(&[call(42), INCREMENT].concat(), false);
    hands_on[58..60].copy_from_slice(&ADD_POINTEE);
    for (name, code) in [
        ("pointer-read", partners(&[ADD_POINTEE, [N, N]].concat(), false)),
        ("pointer-handed-on", hands_on),
    ] {
        let (taken, passed, text) = passed_to_outer(name, &code, &[], "sub_40");
        assert_eq!((taken.len(), passed[0].len()), (2, 2), "{text}");
        assert!(taken[0].contains('*') && passed[0][0].contains("0x50"), "{text}");
    }
}

/// Neither a declared list nor a body that stops short ends the call's list.
#[test]
fn a_list_that_does_not_bind_keeps_the_pointer() {
    let head = [INCREMENT, [N, N]].concat();
    for (name, declared) in [("pointer-declared", "int *p, int b"), ("pointer-variadic", "int *p, ...")] {
        let options = ["--assert", &format!("prototype sub_50 int sub_50({declared})")];
        let (_, passed, text) = passed_to_outer(name, &partners(&head, false), &options, "sub_40");
        assert!(passed[0].len() == 2 && passed[0][0].contains("0x50"), "{text}");
    }
    // *0x1 = a0l, and then two words that are no instruction, or an empty issue.
    for (name, next, count) in [("pointer-cut", [0xffffff; 2], 2), ("pointer-whole", [N, N], 1)] {
        let code = partners(&[[0x900001, 0xc360e2], next].concat(), false);
        let (taken, passed, text) = passed_to_outer(name, &code, &[], "sub_40");
        assert_eq!((taken.len(), passed[0].len()), (1, count), "{text}");
    }
}

/// `inner` is decompiled first and passes r0; `outer` takes a0l and a0h alone.
#[test]
fn a_cycle_member_drops_a_pointer_its_later_partner_leaves_out() {
    let code = partners(&[ADD_HALVES, [N, N]].concat(), true);
    let (taken, passed, text) = passed_to_outer("cycle-pointer", &code, &[], "sub_5a");
    assert_eq!((taken.len(), passed.len(), passed[0].len()), (2, 2, 2), "{text}");
    assert!(passed.iter().flatten().all(|a| !a.contains("0x50")), "{text}");
}

/// A computed call has no callee to learn from, so the order changes nothing.
#[test]
fn a_computed_call_keeps_what_its_own_function_shows() {
    let code = [&SEVEN[..], &CALL_A5, &RETURN, &[N, N], &ADD_HALVES, &RETURN].concat();
    let file = write("computed", &ieee695(&code));
    let declared = ["--define-function", "0x48"];
    let on = export(&file, &declared);
    assert_eq!(on, export(&file, &[&declared[..], &["--option", "protoorder", "off"]].concat()));
    assert!(!function(&on.0, "sub_40").contains("sub_48("), "{}", on.0);
    std::fs::remove_file(file).unwrap();
}

const CALL_A5: [u32; 2] = [0x2bcb50, N]; // callabs(a5)

/// The export of `code`, and its 0x40.
fn exported(name: &str, code: &[u32]) -> (String, String) {
    let file = write(name, &raw(code));
    let (c, h, _) = export(&file, &RAW);
    std::fs::remove_file(file).unwrap();
    (function(&c, "sub_40").to_string(), h)
}

/// `p = g(q); if (!p) h(r);`. The null test moves `p` to `a2h`, which is no sixth
/// word for `h`: `g` has overwritten `a2l`. Taken as one, it made `a0` the result
/// of `g`, which returns a pointer and leaves `a0l` alone on one path.
#[test]
fn a_flag_test_before_an_indirect_call_is_no_argument() {
    // call 0x4c; a2h = r0; if (neq1) goto 0x4a; r0 = 0x3000; callabs(a5); 0x4a: return
    let caller = [&call(10)[..], &[0xb1a280, 0x281e14, 0x8f3000, 0xc26282], &CALL_A5, &RETURN].concat();
    let callee = [
        0xb18400, N, 0xb1a280, 0x281c34, // a2l = 0; a2h = r0; if (eq1) goto 0x5c
        0xb1800e, N, 0x900005, 0xc3608e, // a0l = 7; *(r3+5) = a0l
        0x8f3000, 0xc26282, N, N, N, N, RETURN[0], N, // r0 = 0x3000; return
        0x8f0000, 0xc26282, N, N, N, N, RETURN[0], N, // r0 = 0; return
    ];
    // The caller either never touches a2l or has used it before the call.
    for (name, first) in [("scratch-untouched", [N, N]), ("scratch-written", [0xb18400, N])] {
        let (body, h) = exported(name, &[&first[..], &caller, &callee].concat());
        assert_eq!(arguments(&body, "(*)").len(), 1, "{name}: {body}");
        let declared = h.lines().find(|l| l.contains("sub_4c(")).unwrap();
        assert!(declared.split_once("sub_4c(").unwrap().0.contains('*'), "{name}: {h}");
        assert!(arguments(&h, "sub_4c").iter().all(|a| a.contains('*')), "{name}: {h}");
        let site = body.lines().find(|l| l.contains("sub_4c(")).unwrap().trim_start();
        assert!(!site.starts_with("sub_4c("), "{name}: {body}");
    }
}

/// `int *p = g(); if (p) *q = (int)p;`. A result in r0 is a DATA pointer, and the
/// caller holds it as one although it also shifts the word that it stores.
/// The recovered result register is enough even with `callrettype` off.
#[test]
fn a_result_in_a_pointer_register_is_held_as_a_pointer() {
    // call 0x48; a2h = r0; if (eq1) goto 0x46; *r3 = r0; 0x46: return. 0x48: r0 = 0x3000; return
    let code = [
        &call(8)[..], &[0xb1a280, 0x281c0c, 0xb140c0, N], &RETURN, &[0x8f3000, 0xc26282, N, N, N, N], &RETURN,
    ].concat();
    let file = write("pointer-result", &raw(&code));
    for state in ["on", "off"] {
        let (c, h, _) = export(&file, &[&RAW[..], &["--option", "callrettype", state]].concat());
        assert!(h.contains("void * sub_48("), "{state}: {h}");
        let body = function(&c, "sub_40");
        let site = body.lines().find(|l| l.contains("sub_48(")).unwrap();
        let (held, _) = site.trim().split_once(" = sub_48(").unwrap_or_else(|| panic!("{state}: {body}"));
        assert!(body.lines().any(|l| l.trim().starts_with(&format!("void *{held};"))), "{state}: {body}");
    }
    std::fs::remove_file(file).unwrap();
    // A result in a0l is a number: a2h = a0l; if (eq1) goto 0x46; *(r3+5) = a0l. 0x48: a0l = 7; return
    let code = [&call(8)[..], &[0xb1ab40, 0x281c0c, 0x900005, 0xc3608e], &RETURN, &SEVEN, &RETURN].concat();
    let (body, h) = exported("number-result", &code);
    assert!(h.contains("int sub_48(void);") && body.contains(" = sub_48();"), "{h}\n{body}");
    assert!(!body.contains("void *"), "{body}");
    // A callee that returns in a0l only leaves something in r0, which the caller reads.
    // call 0x48; a2h = r0; if (eq1) goto 0x46; *r3 = r0. 0x48: r0 = 0x3000; a0l = 7; return
    let callee = [&[0x8f3000, 0xc26282, N, N, N, N][..], &SEVEN, &RETURN].concat();
    let code = [&call(8)[..], &[0xb1a280, 0x281c0c, 0xb140c0, N], &RETURN, &callee].concat();
    let (body, h) = exported("number-left-pointer", &code);
    assert!(h.contains("int sub_48("), "{h}");
    if let Some((held, _)) = body.lines().find_map(|l| l.trim().split_once(" = sub_48(")) {
        assert!(!body.contains(&format!("void *{held};")), "{body}");
    }
}

const NULL: [u32; 2] = [0x8f0000, 0xc26282]; // r0 = 0
const FROM_A5H: [u32; 2] = [0xac0068, N]; // r0 = load(a5h, lin)

/// `p ? one : other` with `p` in `r0` and `a5h`, inside a frame of eight registers,
/// after `first` and before `last`. `one` is at 0x4e, `other` two words after it.
fn on_two_paths(first: &[u32], one: &[u32], other: &[u32], last: &[u32]) -> Vec<u32> {
    // push rn3, rn6, gb3, gb4, gb5, a3, a4 and a5; a5h = r0
    let push = [0xb02716, 0x30271c, 0xb02756, 0x302758, 0xb0275a, 0x303786, 0xb03788, 0x30378a, 0xb1a340, N];
    let pop = [0xb0338a, 0x303388, 0xb03386, 0x30265a, 0xb02658, 0x302656, 0xb0261c, 0x302616];
    // cast: a few words. a2h = r0; if (eq1) goto other
    let test = [0xb1a280, N, 0x281c00 | (one.len() as u32 + 4) * 4, N];
    let join = [0x2b0000 | (other.len() as u32 + 2) * 8, N]; // cast: a few words
    [&push[..], first, &test, one, &join, other, last, &pop, &RETURN].concat()
}

fn returns_pointer(h: &str) -> bool {
    h.lines().find(|l| l.contains("sub_40(")).unwrap().split_once("sub_40(").unwrap().0.contains('*')
}

/// Both paths set r0 and meet before the pops. No caller reads the result, and
/// the merges after the join hid the writes from the return.
#[test]
fn a_pointer_written_on_every_path_is_returned() {
    for (name, code) in [
        ("written-each", on_two_paths(&[], &NULL, &FROM_A5H, &[])),
        ("written-after-call", on_two_paths(&CALL_A5, &NULL, &FROM_A5H, &[])),
        ("written-recursive", on_two_paths(&[], &NULL, &call(-0x12), &[])),
    ] {
        let (body, h) = exported(name, &code);
        assert!(returns_pointer(&h), "{name}: {h}\n{body}");
        assert!(!body.contains("return;"), "{name}: {body}");
        if let Some((held, _)) = body.lines().find_map(|l| l.trim().split_once(" = sub_40(")) {
            assert!(body.lines().any(|l| l.trim().starts_with(&format!("void *{held};"))), "{name}: {body}");
        }
        let file = write(name, &raw(&code));
        let (_, h, _) = export(&file, &[&RAW[..], &["--option", "passthrough", "off"]].concat());
        assert!(h.contains("void sub_40("), "{name}: {h}");
        std::fs::remove_file(file).unwrap();
    }
}

/// One path sets r0 for the return, and the other leaves something there.
#[test]
fn a_leftover_pointer_is_not_returned() {
    let read = [0x8f3000, 0xc26282, N, N, N, N, 0xb140c0, N]; // r0 = 0x3000; *r3 = r0
    let cases = [
        ("leftover-entry", on_two_paths(&[], &NULL, &[N, N], &[])),
        ("leftover-step", on_two_paths(&[], &NULL, &[0xb1940c, 0x315214], &[])), // a2h = 6; *r0++ = a2h
        // push(r0); then r0 = 0; pop(r4) or pop(r0)
        ("leftover-restored", on_two_paths(&[0xb02700, N], &[NULL, [0xb02608, N]].concat(), &[0xb02600, N], &[])),
        ("leftover-read", on_two_paths(&[], &NULL, &read, &[])),
        ("leftover-call", on_two_paths(&[], &NULL, &CALL_A5, &[])),
        ("leftover-recursion", on_two_paths(&[], &call(-0xe), &call(-0x12), &[])),
        ("leftover-number", on_two_paths(&[], &NULL, &FROM_A5H, &SEVEN)),
    ];
    for (name, code) in cases {
        let file = write(name, &raw(&code));
        for state in ["bodies", "off"] {
            let (c, h, _) = export(&file, &[&RAW[..], &["--option", "passthrough", state]].concat());
            assert!(!returns_pointer(&h), "{name} {state}: {h}\n{c}");
        }
        std::fs::remove_file(file).unwrap();
    }
}

/// The user's prototype and a caller that reads a0l both say otherwise.
#[test]
fn a_written_pointer_yields_to_a_stated_or_read_result() {
    let file = write("written-stated", &raw(&on_two_paths(&[], &NULL, &FROM_A5H, &[])));
    let (c, h, _) = export(&file, &[&RAW[..], &["--assert", "prototype sub_40 void sub_40(int *p)"]].concat());
    assert!(h.contains("void sub_40(int *p);"), "{h}\n{c}");
    std::fs::remove_file(file).unwrap();
    // call 0x48; a0l = inc(a0l); return. A call in 0x48 leaves the a0l that is read.
    let caller = [&call(8)[..], &[0xa1ac20, N], &RETURN, &[N, N]].concat();
    let file = write("written-read-elsewhere", &raw(&[caller, on_two_paths(&CALL_A5, &NULL, &FROM_A5H, &[])].concat()));
    let seen = ["bodies", "off"].map(|state| export(&file, &[&RAW[..], &["--option", "passthrough", state]].concat()));
    assert_eq!(seen[0], seen[1]);
    assert!(seen[0].1.contains("int sub_48("), "{}", seen[0].1);
    std::fs::remove_file(file).unwrap();
}

/// `f` saves gb3, gb4, a3 and a4 on the stack across the call and pops them behind it.
/// The callee writes a3 and takes two longs in registers, so the saved words are no
/// arguments, whichever of the two is decompiled first. With nothing in flight at the
/// entry the frame is known, and with it which words lie above the link.
#[test]
fn registers_saved_across_a_call_are_not_its_arguments() {
    // a1 = 7L || push(gb3); a0 += a2 || push(gb4); push(a3); push(a4)
    let save = [0x31c20e, 0x302756, 0x130c04, 0x302758, 0xb03786, 0x303788];
    let restore = [0xb03388, 0x303386, 0xb02658, 0x302656];
    let store = [0x880060, 0xc361e2]; // *(long *)0x60 = a0
    let leaf = [&[0x31d340, N, 0x930c02, N][..], &RETURN].concat(); // a3 = a0; a0 += a1
    let caller = |to: i32| [&save[..], &call(to), &store, &restore, &RETURN].concat();
    for (name, code, entries, names) in [
        ("saved-caller-first", [caller(10), leaf.clone()].concat(), ["0x40", "0x50"], ("sub_40", "sub_50")),
        ("saved-callee-first", [leaf.clone(), caller(-12)].concat(), ["0x46", "0x40"], ("sub_46", "sub_40")),
    ] {
        let file = write(name, &raw(&code));
        const IN_FLIGHT: [&str; 19] = [
            "wbReadyN", "wbYoungN", "d2P0", "d2P1", "lateD1", "lateD2", "lateDA", "lateOF", "extYoungAt", "extMiddleAt",
            "extReadyAt", "lsaAge", "leaAge", "lcAge", "statusAge", "countAge", "startAge", "onePass", "ofValid",
        ];
        let facts: Vec<String> = [names.0, names.1]
            .iter()
            .flat_map(|name| IN_FLIGHT.map(|state| format!("entry-register {name} {state} 0")))
            .collect();
        let facts: Vec<&str> = facts.iter().flat_map(|fact| ["--assert", fact.as_str()]).collect();
        let options = [&RAW[..], &["--entry", entries[0], "--entry", entries[1]], &facts].concat();
        let (c, h, _) = export(&file, &options);
        std::fs::remove_file(file).unwrap();
        let taken = arguments(h.lines().find(|l| l.contains(&format!(" {}(", names.1))).unwrap(), names.1);
        assert_eq!(taken.len(), 2, "{name}: {h}\n{c}");
        // Commas in helpers of the first argument, so look at what stands behind it.
        let call = function(&c, names.0).lines().find(|l| l.contains(&format!("{}(", names.1))).unwrap();
        assert!(call.ends_with(",7);"), "{name}: {c}");
    }
}

/// A pointer that the caller left in `r0` is no argument of a function that takes
/// nothing. One that calls through a pointer can hand it on, so there it stays.
#[test]
fn a_leftover_pointer_is_no_argument_of_a_function_without_parameters() {
    // r0 = 0x3000; *r0++ = a2h; call 0x4a; return
    let caller = [&[0x8f3000, 0xc26282, 0x315214, N, N, N][..], &call(4), &RETURN].concat();
    for (name, leaf, passed) in [("takes-nothing", [0x31c20e, N], 0), ("calls-a-pointer", CALL_A5, 1)] {
        let file = write(name, &raw(&[&caller[..], &leaf, &RETURN].concat()));
        let (c, h, _) = export(&file, &[&RAW[..], &["--entry", "0x4a"]].concat());
        let given = arguments(function(&c, "sub_40").split_once('{').unwrap().1, "sub_4a");
        assert_eq!(given.iter().filter(|a| !a.is_empty()).count(), passed, "{name}: {h}\n{c}");
        std::fs::remove_file(file).unwrap();
    }
}

/// Words that the caller did place, after a call that overwrites the accumulators.
#[test]
fn placed_words_stay_arguments_of_an_indirect_call() {
    let callee = [&[0xb18400, 0x31800e][..], &RETURN].concat(); // a2l = 0; a0l = 7; return
    let cases: [(&str, &[u32], usize); 3] = [
        // a0l = 1; a0h = 2; a1l = 3; a1h = 4; a2l = 5; a2h = 6
        ("words-six", &[0xb18002, 0x319004, 0xb18206, 0x319208, 0xb1840a, 0x31940c], 6),
        // a0h = 3, with the callee's result in a0l
        ("words-result", &[0xb19006, N], 2),
        // a0 = 1L; a1 = 5L; a2 = 6L
        ("words-longs", &[0xb1c002, 0x31c20a, 0xb1c40c, N], 3),
    ];
    for (name, placed, count) in cases {
        let to_callee = 2 + placed.len() as i32 + 4;
        let (body, h) = exported(name, &[&call(to_callee)[..], placed, &CALL_A5, &RETURN, &callee].concat());
        assert_eq!(arguments(&body, "(*)").len(), count, "{name}: {h}\n{body}");
    }
    // a0l = 7; a1 = 5L. The long skips a0h.
    let (body, _) = exported("words-long", &[&call(8)[..], &[0xb1800e, 0x31c20a], &CALL_A5, &RETURN, &callee].concat());
    let types = arguments(&body, "(*)");
    assert!(types.last().unwrap().contains("long"), "{body}");
    assert!(body.lines().any(|l| l.contains(")(7,") && l.ends_with(",5);")), "{body}");
}

/// `a2l` can still be the caller's own parameter where no call, or a call on one
/// path only, comes before `a2h = 6; callabs(a5)`.
#[test]
fn an_incoming_word_below_a_placed_one_stays_an_argument() {
    let last = [&[0xb1940c, 0x2bcb50][..], &RETURN].concat();
    // a2h = r0; if (eq1) goto 0x44; call 0x48. 0x48: a2l = 0; a0l = 7; return
    let sometimes = [&[0xb1a280, 0x281c0c][..], &call(6), &last, &[0xb18400, 0x31800e], &RETURN].concat();
    for (name, code) in [("incoming-word", &last), ("incoming-path", &sometimes)] {
        let (body, _) = exported(name, code);
        assert!(body.lines().any(|l| l.contains("(*)(") && l.ends_with(",6);")), "{name}: {body}");
    }
}

/// 0x40 loads the number 0x50 into r0, a DATA address, and calls 0x48. The
/// function at CODE:0x50 is not reached by that number.
#[test]
fn graph_queries_use_code_words() {
    let code = [&[0x800050, 0xc64280][..], &call(6), &RETURN, &[N, N], &ADD_HALVES, &RETURN, &[N, N, N, N], &SEVEN, &RETURN].concat();
    for (name, bytes) in [("graph-ieee", ieee695(&code)), ("graph-tiof", tiof(&code))] {
        let file = write(name, &bytes);
        let run = |extra: &[&str]| {
            let mut argv = vec!["functions", file.to_str().unwrap(), "--json", "--define-function", "0x50"];
            argv.extend(extra);
            let (out, err, status) = common::run_kuna(&argv);
            (serde_json::from_str::<Value>(&out).unwrap_or_default(), err, status)
        };
        let addresses = |doc: &Value| -> Vec<u64> {
            doc["functions"].as_array().unwrap().iter().map(|f| f["address"].as_u64().unwrap()).collect()
        };
        assert_eq!(addresses(&run(&[]).0), [0x40, 0x48, 0x50], "{name}");
        let (doc, err, status) = run(&["--summary"]);
        assert_eq!(status, 0, "{name}: {err}");
        assert_eq!(doc["summary"]["entry"]["address"], 0x40, "{name}: {doc}");
        assert_eq!(doc["summary"]["reachable_from_entry"], 2, "{name}: {doc}");
        for (from, reached) in [("0x40", &[0x40, 0x48][..]), ("40", &[0x40, 0x48]), ("sub_40", &[0x40, 0x48]), ("0x48", &[0x48]), ("0x50", &[0x50])] {
            let (doc, err, status) = run(&["--reachable-from", from]);
            assert_eq!(status, 0, "{name} {from}: {err}");
            assert_eq!(addresses(&doc), reached, "{name} {from}");
        }
        let (_, err, status) = run(&["--reachable-from", "0x70"]);
        assert!(status != 0 && err.contains("0x70 is in no discovered function"), "{name}: {err}");
        let (_, err, status) = run(&["--reachable-from", "0xffffffffffffffff"]);
        assert!(status != 0 && err.contains("overflows"), "{name}: {err}");
        std::fs::remove_file(file).unwrap();
    }
}

/// A DATA name can spell a CODE word number. The two loads also put that
/// word number and its byte offset in registers. Neither is a graph edge.
#[test]
fn a_data_name_is_not_a_hexadecimal_graph_root() {
    // At 0xaac: r0 = 0xabc; r1 = 0x2034; return. 0x2034 = 3 * 0xabc.
    let mut code = [N; 20];
    code[..6].copy_from_slice(&[0x800abc, 0xc64280, 0x802034, 0xc64284, RETURN[0], N]);
    code[16..18].copy_from_slice(&SEVEN);
    code[18..].copy_from_slice(&RETURN);
    let bytes: Vec<_> = code.iter().flat_map(|w| w.to_be_bytes().into_iter().skip(1)).collect();
    let image = module([
        b"\xf0\x20\x00\xf1\xce\x20\x00\x26\x01",
        b"",
        &[
            &b"\xe6\x01\xc1\xd3\x04text\x03\xe2\xcc\x01\x82\x0a\xac\xe2\xd3\x01\x14"[..],
            b"\xe6\x02\xc1\xd3\x04data\x02\xe2\xcc\x02\x40\xe2\xd3\x02\x01",
        ].concat(),
        b"\xe8\x20\x03abc\xf1\xc9\x20\x00\x08\x82\x01\x02\xe2\xc9\x20\x40",
        b"",
        &[
            &b"\xe5\x01\xe2\xd0\x01\x82\x0a\xac\xed\x3c"[..],
            &bytes,
            b"\xe5\x02\xe2\xd0\x02\x40\xed\x02\x12\x34",
        ].concat(),
        b"\xe2\xc7\xbe\x82\x0a\xac\xbf",
        b"\xe1",
    ]);
    let file = write("graph-data-name", &image);
    let run = |from: &str| {
        common::run_kuna(&[
            "functions", file.to_str().unwrap(), "--json", "--define-function", "0xabc", "--reachable-from", from,
        ])
    };
    for (from, address) in [("aac", 0xaac), ("0xabc", 0xabc)] {
        let (out, err, status) = run(from);
        assert_eq!(status, 0, "{from}: {err}");
        let doc: Value = serde_json::from_str(&out).unwrap();
        let functions = doc["functions"].as_array().unwrap();
        assert_eq!(functions.len(), 1, "{from}: {out}");
        assert_eq!(functions[0]["address"], address, "{from}: {out}");
    }
    let (_, err, status) = run("abc");
    assert!(status != 0 && err.contains("abc") && err.contains("DATA"), "{err}");
    std::fs::remove_file(file).unwrap();
}

/// The address of a frame word has a word displacement even when the base
/// has no declared element type. ccarm rejects subscripts on void pointers.
#[test]
fn frame_word_address_steps_in_data_words() {
    let code = [
        0xbffff8, 0xc6029f, N, N, N, N, // link(r7,-8); two empty issues
        0x80fffb, 0xc04e80, // r0 == r7-5
        0x9000fb, 0xc3609e, // *(r7-5) = a0l
    ];
    let takes_pointer = [0xb1a000, N]; // a0l = r0
    let image = [code.as_slice(), &call(6), &[0x2c580e, N], &RETURN, &takes_pointer, &RETURN, &[N; 4]].concat();
    let file = write("frame-address", &raw(&image));
    let (body, _, _) = export(&file, &RAW);
    let _ = std::fs::remove_file(file);
    assert!(body.lines().any(|l| l.contains("&((unsigned int *)") && l.contains(")[-5]")), "{body}");
}

const POP_LSA: [u32; 2] = [0x303204, N];
const PUSH_LSA: [u32; 2] = [0x303604, N];
const EMPTY: [u32; 2] = [N, N];

/// The C of `body` at 0x40, in which `CALL` stands for a call of `leaf`, `POINT`
/// for `a5 = leaf` and `REPOINT` for `a5l = leaf + 2`.
fn with_leaf(name: &str, body: &[[u32; 2]], leaf: &[[u32; 2]]) -> String {
    with_leaf_options(name, body, leaf, &[])
}

fn leaf_words(body: &[[u32; 2]], leaf: &[[u32; 2]]) -> Vec<u32> {
    let to = body.len() as i32 + 2; // cast: a handful of pairs
    let at = 0x800040 + 2 * to as u32; // cast: positive
    let mut code: Vec<u32> = body.iter().enumerate()
        .flat_map(|(i, &pair)| match pair {
            CALL => call(2 * (to - i as i32)),
            POINT => [at, 0xc6c234],
            REPOINT => [at + 2, 0xc64254],
            _ => pair,
        })
        .collect();
    code.extend([EMPTY; 2].concat());
    code.extend(leaf.concat());
    code.extend([EMPTY; 4].concat());
    code
}

fn with_leaf_options(name: &str, body: &[[u32; 2]], leaf: &[[u32; 2]], options: &[&str]) -> String {
    let file = write(name, &raw(&leaf_words(body, leaf)));
    let (c, _, err) = export(&file, &[&RAW[..], options].concat());
    std::fs::remove_file(file).unwrap();
    assert!(!err.contains("panicked"), "{name}: {err}");
    function(&c, "sub_40").to_owned()
}

const CALL: [u32; 2] = [0, 0];
const POINT: [u32; 2] = [0, 1];
const REPOINT: [u32; 2] = [0, 2];
/// The jump through `lsa` when it has no known target.
const LOST: &str = "lsa)(";

/// repeat (`count`) block over a call and `r0++`, with `tail` empty pairs.
fn counted(opener: u32, tail: usize) -> Vec<[u32; 2]> {
    let end = 2 * (tail as u32 + 2);
    let opener = if opener == 0 { 0x2a8000 | end << 3 } else { 0x2a0000 | opener << 8 | end << 2 };
    [&[EMPTY, [opener, N], CALL, [0x2c8100, N]][..], &vec![EMPTY; tail], &[RETURN]].concat()
}

#[test]
fn a_block_goes_round_a_call_that_leaves_its_loop_alone() {
    let long: Vec<_> = [vec![SEVEN; 200], vec![RETURN]].concat();
    for (leaf, body) in [("bare", vec![RETURN]), ("works", vec![SEVEN, ADD_HALVES, RETURN]), ("long", long)] {
        // 0 takes the count from a0l.
        for count in [0, 1, 2, 3] {
            let name = format!("loop-{leaf}-{count}");
            let c = with_leaf(&name, &counted(count, 1), &body);
            assert!(!c.contains(LOST) && !c.contains("loopStateError"), "{name}: {c}");
            assert_eq!(c.matches("while (").count(), 1, "{name}: {c}");
            assert!(!c.contains("switch(lsa)"), "{name}: {c}");
            assert_eq!(c.matches("sub_50(").count(), 1, "{name}: {c}");
        }
    }
}

#[test]
fn an_early_return_from_an_inner_block_guards_the_outer_repeat() {
    // repeat (3) block { if (lt1) return {6}; ... }; return
    let early = [&[[0x2a0300 | 18 << 2, N], [N, 0x2be096]][..], &[EMPTY; 8], &[RETURN]].concat();
    let c = with_leaf("loop-own-return", &counted(3, 1), &early);
    assert!(!c.contains(LOST), "{c}");
    assert_eq!(c.matches("while (").count(), 1, "{c}");
    let after_call = c.split_once("sub_50();").expect("inner block call").1;
    let repeat = after_call.split_once("while (").expect("outer repeat").0;
    assert!(repeat.contains("lea != 0x48"), "{c}");
}

#[test]
fn a_call_that_names_the_loop_registers_keeps_the_jump_open() {
    let slots = [PUSH_LSA, EMPTY, EMPTY, [RETURN[0] | 2 << 1, N], EMPTY, POP_LSA];
    for (name, body, trap) in [
        ("loop-slot-pop", &slots[..], true),
        ("loop-old-pop", &[PUSH_LSA, EMPTY, EMPTY, POP_LSA, RETURN], true),
        ("loop-other-start", &[[0x303606, N], EMPTY, EMPTY, POP_LSA, RETURN], true),
        ("loop-one-issue", &[[0x2a0100 | 2 << 2, N], EMPTY, RETURN], false),
        // A block of its own, and then: a pop in the last slot, or a count
        // from a0l that can be zero.
        ("loop-own-pop", &[PUSH_LSA, OWN_BLOCK, EMPTY, EMPTY, [RETURN[0] | 2 << 1, N], EMPTY, POP_LSA], false),
        ("loop-own-count", &[[0x2a8000 | 4 << 3, N], EMPTY, EMPTY, RETURN], false),
    ] {
        let c = with_leaf(name, &counted(3, 1), body);
        assert!(c.contains(LOST), "{name}: {c}");
        assert!(!trap || c.contains("loopStateError(1)"), "{name}: {c}");
    }
}

/// repeat (2) block over two empty issues.
const OWN_BLOCK: [u32; 2] = [0x2a0200 | 4 << 2, N];

/// Neither the plain helper nor the one with a block may lose the start that the
/// other one needs.
#[test]
fn a_block_goes_round_calls_of_two_kinds() {
    const LEAF: [u32; 2] = [0, 3];
    let works = [SEVEN, ADD_HALVES, RETURN];
    let own = [OWN_BLOCK, EMPTY, EMPTY, RETURN];
    let pops = [PUSH_LSA, EMPTY, EMPTY, POP_LSA, RETURN];
    // repeat (3) block { call first; call second; r0++; nop }; return
    for (name, calls, leaf, closes) in [
        ("loop-leaf-block", [LEAF, CALL], &works[..], true),
        ("loop-block-leaf", [CALL, LEAF], &works, true),
        ("loop-pops-block", [LEAF, CALL], &pops, false),
        ("loop-block-pops", [CALL, LEAF], &pops, false),
    ] {
        let mut body = vec![EMPTY, [0x2a0300 | 8 << 2, N], calls[0], calls[1], [0x2c8100, N], EMPTY, RETURN, EMPTY, EMPTY];
        let at = body.len();
        for (i, pair) in body.iter_mut().enumerate() {
            if *pair == LEAF { *pair = call(2 * (at - i) as i32); } // cast: a handful of pairs
        }
        body.extend(leaf);
        body.extend([EMPTY; 2]);
        let c = with_leaf(name, &body, &own);
        assert_eq!(!c.contains(LOST), closes, "{name}: {c}");
    }
}

/// The same through a pointer that holds one constant on every pass.
#[test]
fn a_block_goes_round_a_constant_pointer_to_a_block() {
    let own = [OWN_BLOCK, EMPTY, EMPTY, RETURN];
    for (name, leaf) in [("loop-pointer-own", own.to_vec()), ("loop-pointer-block", stub(&own))] {
        let c = with_leaf(name, &counted_pointer(POINT, EMPTY), &leaf);
        assert!(!c.contains(LOST) && c.contains("0x56"), "{name}: {c}");
    }
}

/// A count of zero leaves an inner block open, at the level that the outer one has
/// for a caller one level deeper. The two are not the same block.
#[test]
fn an_inner_block_left_open_does_not_hide_the_outer_one() {
    // repeat (a0l) block over eight issues
    let inner = [&[[0x2a8000 | 16 << 3, N], [0x2c8100, N]][..], &[EMPTY; 7]].concat();
    // repeat (3) block { inner; inner; nop; nop }; return
    let body = [&[EMPTY, [0x2a0300 | 40 << 2, N]][..], &inner, &inner, &[EMPTY, EMPTY, RETURN]].concat();
    let c = with_leaf("loop-two-counted", &body, &[RETURN]);
    assert!(!c.contains(LOST), "{c}");
}

/// `continue` goes to the start of the block that is open. Behind an inner block
/// with a count of zero that is the inner one.
#[test]
fn a_continue_behind_an_inner_block_has_a_start_for_each_open_block() {
    // repeat (a2l) block over eight issues
    let inner = [&[[0x2a8400 | 16 << 3, N], [0x2c8100, N]][..], &[EMPTY; 7]].concat();
    for (name, inners, tail, known) in [
        ("loop-continue", 1, EMPTY, true),
        ("loop-continue-two", 2, EMPTY, true),
        ("loop-continue-popped", 1, POP_LSA, false),
    ] {
        // repeat (a0l) block { inner; ifexe(ce1) continue; tail; nop; nop; nop }; return
        let rows = 9 * inners + 5;
        let body = [
            &[EMPTY, [0x2a8000 | 2 * rows << 3, N]][..], &inner.repeat(inners as usize), // cast: one or two
            &[[0x2b4001 | 10 << 3, N], tail, EMPTY, EMPTY, EMPTY, RETURN],
        ].concat();
        let c = with_leaf(name, &body, &[RETURN]);
        let computed = c.contains(LOST) || c.contains("(*(void (*)(") || c.contains("(*(code *)");
        assert_eq!(!computed, known, "{name}: {c}");
    }
}

/// The leaf calls through a5. A statement about that call is usable in
/// the caller's loop only if it becomes a direct call to a preserving body.
#[test]
fn a_named_callback_inside_a_loop_is_independent_of_selection_order() {
    let body = counted(3, 1);
    let leaf = [CALL_A5, RETURN, SEVEN, RETURN, POP_LSA, RETURN];
    for order in ["off", "cycles"] {
        for (first, second) in [("0x40", "0x50"), ("0x50", "0x40")] {
            for (target, preserved) in [("", false), ("0x54", true), ("0x58", false)] {
                let mut opts = vec!["--option", "protoorder", order, "--addr", first, "--addr", second,
                    "--define-function", "0x50", "--define-function", "0x54", "--define-function", "0x58"];
                let fact = format!("callee sub_50::0x50 {target}");
                if !target.is_empty() {
                    opts.extend(["--assert-strict", "--assert", &fact]);
                }
                let c = with_leaf_options("loop-named-callback", &body, &leaf, &opts);
                assert_eq!(!c.contains(LOST), preserved, "{order} {first} {target}: {c}");
                assert_eq!(c.contains("while ("), preserved, "{order} {first} {target}: {c}");
            }
        }
    }
}

/// A flow statement belongs to the owner; a nested proof cannot replay it.
#[test]
fn a_named_callback_with_a_flow_override_is_not_a_loop_proof() {
    let leaf = [CALL_A5, RETURN, SEVEN, RETURN];
    for (first, second) in [("0x40", "0x50"), ("0x50", "0x40")] {
        let c = with_leaf_options("loop-changed-flow", &counted(3, 1), &leaf, &[
            "--option", "protoorder", "off", "--addr", first, "--addr", second,
            "--define-function", "0x50", "--define-function", "0x54", "--assert-strict",
            "--assert", "callee sub_50::0x50 0x54", "--assert", "flow sub_50::0x50 callreturn",
        ]);
        assert!(c.contains(LOST), "{first}: {c}");
    }
}

#[test]
fn a_named_callback_in_the_loop_itself_is_checked() {
    let mut body = counted(3, 1);
    body[2] = CALL_A5;
    for (target, kept) in [("0x50", true), ("0x54", false)] {
        let fact = format!("callee sub_40::0x44 {target}");
        let c = with_leaf_options("loop-own-target", &body, &[SEVEN, RETURN, POP_LSA, RETURN], &[
            "--define-function", "0x50", "--define-function", "0x54", "--assert-strict", "--assert", &fact,
        ]);
        assert_eq!(!c.contains(LOST), kept, "{target}: {c}");
    }
}

/// The callee opens and closes a block inside the caller's, at any level.
#[test]
fn a_block_goes_round_a_call_that_closes_its_own_block() {
    let own = [OWN_BLOCK, EMPTY, EMPTY, RETURN];
    let once = [[0x2a0100 | 4 << 2, N], EMPTY, EMPTY, RETURN];
    // repeat (outer) block { repeat (inner) block { call; r0++; nop } nop; nop }; return
    let nested = |outer: u32, inner: u32| vec![
        EMPTY, [0x2a0000 | outer << 8 | 12 << 2, N], [0x2a0000 | inner << 8 | 6 << 2, N], CALL, [0x2c8100, N],
        EMPTY, EMPTY, EMPTY, RETURN,
    ];
    // push(lsa); pop(a1): reads the start and leaves it alone.
    let read = [PUSH_LSA, EMPTY, EMPTY, [0x303382, N], RETURN];
    let twice = [
        EMPTY, [0x2a0200 | 14 << 2, N], [0x2a0300 | 8 << 2, N], CALL, CALL, [0x2c8100, N],
        EMPTY, EMPTY, EMPTY, RETURN,
    ];
    for (name, body, leaf) in [
        ("loop-own-block", counted(3, 1), own.to_vec()),
        ("loop-own-once", counted(3, 1), once.to_vec()),
        ("loop-own-counted", counted(0, 1), own.to_vec()),
        ("loop-stub-block", counted(3, 1), stub(&own)),
        ("loop-stubs-block", counted(3, 1), stub(&stub(&own))),
        ("loop-own-read", counted(3, 1), read.to_vec()),
        // Far more p-code than instructions, all of it in front of the block.
        ("loop-own-long", [SEVEN, ADD_HALVES].repeat(200).into_iter().chain(counted(3, 1)).collect(), own.to_vec()),
        ("loop-once-block", counted(1, 1), own.to_vec()),
        ("loop-once-once", counted(1, 1), once.to_vec()),
        ("loop-own-nested", nested(2, 3), own.to_vec()),
        // At the fourth level the first call ends the block that the second one is in.
        ("loop-own-twice", twice.to_vec(), own.to_vec()),
        ("loop-nested-once", nested(1, 1), own.to_vec()),
        ("loop-nested-outer-once", nested(1, 3), own.to_vec()),
        ("loop-nested-inner-once", nested(2, 1), own.to_vec()),
    ] {
        let c = with_leaf(name, &body, &leaf);
        assert!(!c.contains(LOST), "{name}: {c}");
        let callee = format!("sub_{:x}(", 0x40 + 2 * (body.len() + 2));
        assert!(c.contains(&callee), "{name}: no {callee} in {c}");
    }
}

/// `ccarm` rejects a call without a prototype. Both operations stop where no result is
/// known, and each has one argument, no wider than a word.
#[test]
fn the_compiler_gets_a_prototype_for_each_stop_the_code_calls() {
    let pops = leaf_words(&counted(3, 1), &[PUSH_LSA, EMPTY, EMPTY, POP_LSA, RETURN]);
    // astatus = *0x40; return
    let status = [EMPTY, EMPTY, EMPTY, EMPTY, [0xb80040, 0xc362e4], EMPTY, EMPTY, RETURN, EMPTY, EMPTY].concat();
    for (image, name, parameter, other) in [
        (pops, "loopStateError", "reason", "portTrapArmed"),
        (status, "portTrapArmed", "bits", "loopStateError"),
    ] {
        let file = write(name, &raw(&image));
        let located = write(&format!("{name}-located"), &ieee695(&image));
        for (input, mode, options) in [
            (&file, &RAW[..], &[][..]),
            (&file, &RAW[..], &["--stream"]),
            (&file, &RAW[..], &["--layout", "per-function"]),
            (&located, &[][..], &["--jobs", "2"]),
        ] {
            let out = tempfile::tempdir().unwrap();
            let project = ["decompile-project", input.to_str().unwrap(), "-o", out.path().to_str().unwrap()];
            let (stdout, stderr, status) = common::run_kuna(&[&project[..], mode, options].concat());
            assert_eq!(status, 0, "{options:?}: {stderr}{stdout}");
            let (mut c, mut h) = (String::new(), String::new());
            let mut folders = vec![out.path().to_owned()];
            while let Some(folder) = folders.pop() {
                for path in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
                    match path.extension().and_then(|end| end.to_str()) {
                        _ if path.is_dir() => folders.push(path),
                        Some("c") => c += &std::fs::read_to_string(path).unwrap(),
                        Some("h") => h += &std::fs::read_to_string(path).unwrap(),
                        _ => {}
                    }
                }
            }
            assert!(c.contains(&format!("{name}(")), "{options:?}: {c}");
            let prototype = format!("\nextern void {name}(unsigned int {parameter}); /* must stop */\n");
            assert_eq!(h.matches(&prototype).count(), 1, "{options:?}: {h}");
            assert!(!h.contains(other), "{options:?}: {h}");
        }
        std::fs::remove_file(file).unwrap();
        std::fs::remove_file(located).unwrap();
    }
}

/// `call` three pairs on, then `return`: a stub in front of `inner`.
fn stub(inner: &[[u32; 2]]) -> Vec<[u32; 2]> {
    [&[call(6), RETURN, EMPTY][..], inner].concat()
}

/// repeat (3) block over `callabs(a5)`, `r0++` and `last`, behind `first`.
fn counted_pointer(first: [u32; 2], last: [u32; 2]) -> Vec<[u32; 2]> {
    let mut block = counted(3, 1);
    block[2] = CALL_A5;
    block[4] = last;
    [&[first, EMPTY, EMPTY][..], &block].concat()
}

#[test]
fn a_block_goes_round_a_stub_and_a_constant_pointer() {
    let works = [SEVEN, ADD_HALVES, RETURN];
    for (name, body, leaf, call) in [
        ("loop-stub", counted(3, 1), stub(&works), "sub_50("),
        ("loop-stubs", counted(3, 1), stub(&stub(&works)), "sub_50("),
        ("loop-pointer", counted_pointer(POINT, EMPTY), works.to_vec(), "0x56"),
        ("loop-pointer-stub", counted_pointer(POINT, EMPTY), stub(&works), "0x56"),
    ] {
        let c = with_leaf(name, &body, &leaf);
        assert!(!c.contains(LOST) && !c.contains("loopStateError"), "{name}: {c}");
        assert_eq!(c.matches("while (").count(), 1, "{name}: {c}");
        assert_eq!(c.matches(call).count(), 1, "{name}: {c}");
    }
}

/// A constant pointer to a function that the export knows becomes a direct call.
/// While the loop is open that is the target of the first pass only.
#[test]
fn a_known_target_is_not_committed_before_the_loop_closes() {
    let works = [SEVEN, ADD_HALVES, RETURN];
    let pops = [PUSH_LSA, EMPTY, EMPTY, POP_LSA, RETURN];
    let known = ["--define-function", "0x40", "--define-function", "0x56", "--define-function", "0x58"];
    let c = with_leaf_options("known-one", &counted_pointer(POINT, EMPTY), &works, &known[..4]);
    assert!(!c.contains(LOST) && !c.contains("loopStateError"), "{c}");
    assert!(c.matches("while (").count() == 1 && c.matches("sub_56(").count() == 1, "{c}");
    // The second pass calls 0x58.
    let c = with_leaf_options("known-two", &counted_pointer(POINT, REPOINT), &works, &known);
    assert!(c.contains(LOST) && !c.contains("while ("), "{c}");
    // No pass can close this one, so the call keeps its name.
    let c = with_leaf_options("known-pops", &counted_pointer(POINT, EMPTY), &pops, &known[..4]);
    assert!(c.contains(LOST) && c.contains("sub_56("), "{c}");
}

/// The pointer has one value only on the first pass, is the caller's own, or
/// leads to code that names a loop register, also behind a stub.
#[test]
fn a_block_stays_open_around_an_unproven_target() {
    let works = [SEVEN, ADD_HALVES, RETURN];
    let pops = [PUSH_LSA, EMPTY, EMPTY, POP_LSA, RETURN];
    const HOOK: [u32; 2] = [0xb80040, 0xcf4401];
    let block = [OWN_BLOCK, EMPTY, EMPTY, RETURN];
    for (name, body, leaf) in [
        ("loop-second-target", counted_pointer(POINT, REPOINT), works.to_vec()),
        ("loop-own-pointer", counted_pointer(EMPTY, EMPTY), works.to_vec()),
        ("loop-pointer-pops", counted_pointer(POINT, EMPTY), pops.to_vec()),
        // callabs(*(long *)0x40): the program can store another address there.
        ("loop-pointer-hook", counted_pointer(POINT, EMPTY), vec![HOOK, RETURN]),
        ("loop-pointer-block-hook", counted_pointer(POINT, EMPTY), [&block[..3], &[HOOK, RETURN]].concat()),
        ("loop-pointer-one-issue", counted_pointer(POINT, EMPTY), vec![[0x2a0100 | 2 << 2, N], EMPTY, RETURN]),
        ("loop-pointer-block-twice", counted_pointer(POINT, REPOINT), block.to_vec()),
        ("loop-stub-pops", counted(3, 1), stub(&pops)),
        ("loop-stub-pointer", counted(3, 1), stub(&[CALL_A5, RETURN])),
    ] {
        let c = with_leaf(name, &body, &leaf);
        assert!(c.contains(LOST), "{name}: {c}");
    }
}

/// A third word forces a second argument even if the body ignores it. Forwarding
/// the ignored word must not make it an input to the caller.
#[test]
fn a_slot_before_a_live_word_keeps_its_place_but_not_a_dead_value() {
    for (tag, upper, middle) in [
        ("gap", N, [N, N]),
        ("read", N, ADD_HALVES),
        ("placed", 0x319012, [N, N]), // a0h = 9
    ] {
        // a0l = 1; a1l = 3; call 0x48; return. Store a1l and then a0l through r3.
        let code = [
            &[0xb18002, upper, 0xb18206, N][..], &call(4), &RETURN, &middle,
            &[0x910005, 0xc3608e, 0x900006, 0xc3608e], &RETURN,
        ].concat();
        let file = write(&format!("middle-{tag}"), &raw(&code));
        let (c, h, _) = export(&file, &RAW);
        std::fs::remove_file(file).unwrap();
        let body = function(&c, "sub_40");
        let args = arguments(body, "sub_48");
        assert_eq!(args.len(), 3, "{tag}: {h} {body}");
        assert_eq!(args[1] == "0", tag == "gap", "{tag}: {h} {body}");
        if tag == "placed" {
            assert_eq!(args[1], "9", "{body}");
        }
        if tag == "gap" {
            assert!(arguments(&h, "sub_40").is_empty(), "{h}");
        }
    }
}

/// `return status & 0xff;` states one byte of `a2l`, and the call lost it. The
/// caller sets a register or its half all the same.
#[test]
fn a_byte_of_a_word_is_still_that_words_argument() {
    const MASK: [u32; 2] = [0x8f00ff, 0xe64a4a]; // a2l &= 0xff
    const WORD: [u32; 2] = [0xb1aa04, N]; // a0l = a2l
    let narrow = |list: &[String]| list.last().is_some_and(|a| a.contains("1 a"));
    let passed = |name: &str, last: [u32; 2], callee: &[u32]| {
        // a0 = 1L; a1 = 5L; last; call the function behind the return; return
        let code = [&[0xb1c002, 0x31c20a][..], &last, &call(4), &RETURN, callee, &RETURN].concat();
        let (body, h) = exported(name, &code);
        (arguments(&body, "sub_48"), arguments(&h, "sub_48"), arguments(&h, "sub_40"), format!("{name}: {h}\n{body}"))
    };
    let byte = [MASK, WORD].concat();
    // a2 = 6L or a2l = 6
    for (name, last) in [("byte-whole", [0xb1c40c, N]), ("byte-half", [0xb1840c, N])] {
        let (args, taken, _, shown) = passed(name, last, &byte);
        assert!(taken.len() == 3 && narrow(&taken), "{shown}");
        assert_eq!(args, ["1", "5", "6"], "{shown}");
    }
    // Nothing sets a2: the caller hands on its own, as it does for the whole word.
    for (name, callee, site) in
        [("byte-unset", &byte[..], "sub_48(1,5,(uint1)a2);"), ("word-unset", &WORD, "sub_48(1,5,a2);")]
    {
        let (_, _, own, shown) = passed(name, [N, N], callee);
        assert!(own.len() == 3 && shown.contains(site), "{shown}");
    }
    // a0 = a1 ignores a2, and a0 |= a2 takes all of it.
    let (args, taken, _, shown) = passed("byte-ignored", [0xb1c40c, N], &[0xb1d042, N]);
    assert!(args.len() == 2 && taken.len() == 2, "{shown}");
    let (args, taken, _, shown) = passed("byte-long", [0xb1c40c, N], &[0xeb0c04, N]);
    assert!(taken.len() == 3 && taken[2].contains("long") && args[2] == "6", "{shown}");
    // a0l = 1; a0h = 2; call 0x46. 0x46: a0h &= 0xff; a0l += a0h
    let code = [&[0xb18002, 0x319004][..], &call(4), &RETURN, &[0x8f00ff, 0xe66262], &ADD_HALVES, &RETURN].concat();
    let (body, h) = exported("byte-upper", &code);
    assert!(narrow(&arguments(&h, "sub_46")), "{h}\n{body}");
    assert_eq!(arguments(&body, "sub_46"), ["1", "2"], "{h}\n{body}");
}

const POP_A1: [u32; 2] = [0x303382, N];
const STORE_A1: [u32; 2] = [0x890060, 0xc361e2]; // *(long*)0x60 = a1
const PUSH_A0: [u32; 2] = [0x303780, N];
const PUSH_A1: [u32; 2] = [0x303782, N];
const OR_A1: [u32; 2] = [0x6b0c02, N]; // a0 |= a1

/// `call` at 0x48 behind four empty issues, `slots`, and the code it returns to.
fn calls_onward(call: [u32; 2], slots: &[[u32; 2]], rest: &[[u32; 2]]) -> Vec<u32> {
    [&[EMPTY; 4][..], &[call], slots, rest, &[EMPTY; 4]].concat().concat()
}

/// A near call of the pair behind its slots, which stands `words` further on.
fn near_call(words: u32, slots: u32) -> [u32; 2] {
    [0x2b2000 | words << 3 | slots << 1, N]
}

/// `call next {n}; ...; pop(a1)` reads the PC. The code behind it is the same function,
/// and `a1` is the address that the call has saved.
#[test]
fn a_call_that_pops_its_own_target_is_no_call() {
    for slots in 0..4u32 {
        let words = 2 + 2 * slots;
        let near = near_call(words, slots);
        let [low, high] = call(words as i32); // cast: at most eight
        for (form, site) in [("left", near), ("right", [N, near[0]]), ("far", [low, high | slots << 11])] {
            let delay = vec![[0x21ac20, N]; slots as usize]; // a0l = inc(a0l); cast: at most three
            let code = calls_onward(site, &delay, &[EMPTY, EMPTY, POP_A1, STORE_A1, RETURN]);
            let (c, h) = exported(&format!("own-pc-{form}-{slots}"), &code);
            let next = 0x48 + words;
            assert!(!h.contains(&format!("sub_{next:x}(")) && !c.contains(&format!("sub_{next:x}(")), "{form} {slots}: {h}\n{c}");
            let constants = [format!("0x{next:x}"), next.to_string()];
            assert!(c.contains("relocated"), "{form} {slots}: {c}");
            let mut words = c.split(|ch: char| !ch.is_ascii_alphanumeric());
            assert!(words.any(|word| constants.iter().any(|n| word.trim_end_matches(['U', 'L']) == n)), "{form} {slots}: {c}");
        }
    }
}

/// Without the matching pop, the code behind the call runs once for the call and once more.
#[test]
fn a_call_of_the_next_pair_without_the_matching_pop_stays_a_call() {
    const INTO_SP: [u32; 2] = [0x2c3c06, N]; // sp == r3
    const SKIP: [u32; 2] = [0xabec00, 0x281e14]; // if (neq1) goto the pair eight words on
    let near = near_call(2, 0);
    for (name, site, slots, rest, target) in [
        ("none", near, vec![], vec![SEVEN, RETURN], 0x4a),
        ("return-first", near, vec![], vec![RETURN, POP_A1, STORE_A1, RETURN], 0x4a),
        ("conditional", near, vec![], vec![SKIP, POP_A1, STORE_A1, RETURN, SEVEN, RETURN], 0x4a),
        // The pop takes the pushed word and half of the link.
        ("push-first", near, vec![], vec![PUSH_LSA, POP_A1, POP_LSA, STORE_A1, RETURN], 0x4a),
        ("push-in-slot", near_call(4, 1), vec![PUSH_LSA], vec![POP_A1, POP_LSA, STORE_A1, RETURN], 0x4c),
        ("moved-stack", near, vec![], vec![INTO_SP, POP_A1, STORE_A1, RETURN], 0x4a),
        // A store that has landed can have changed the link.
        ("store-first", near, vec![], vec![STORE_A1, EMPTY, EMPTY, EMPTY, POP_A1, STORE_A1, RETURN], 0x4a),
        // The call saves 0x4a and goes to 0x4c, so the pop reads another address.
        ("other-pc", near_call(4, 0), vec![], vec![EMPTY, POP_A1, STORE_A1, RETURN], 0x4c),
    ] {
        let (c, h) = exported(&format!("own-pc-{name}"), &calls_onward(site, &slots, &rest));
        let callee = format!("sub_{target:x}(");
        assert!(h.contains(&callee) && c.contains(&callee), "{name}: {h}\n{c}");
    }
}

/// `push(a1); return` goes to the target once more, so the call is a real one. The address
/// may take any way back to the stack.
#[test]
fn a_popped_address_that_a_return_can_take_stays_a_call() {
    const LINK: [u32; 2] = [0xbffffb, 0xc6029f]; // link(r7, -5)
    const SPILL: [u32; 2] = [0x8900ff, 0xc3619e]; // *(long*)(r7-1) = a1
    const RELOAD: [u32; 2] = [0xa700ff, 0xc36221]; // a0 = *(long*)(r7-1)
    const LEAVE: [u32; 2] = [0x2c580e, N]; // leave(r7)
    for (name, rest) in [
        ("same", vec![POP_A1, PUSH_A1, EMPTY, EMPTY, RETURN]),
        ("copy", vec![POP_A1, OR_A1, EMPTY, PUSH_A0, EMPTY, EMPTY, RETURN]),
        ("spill", vec![POP_A1, LINK, EMPTY, EMPTY, SPILL, EMPTY, EMPTY, RELOAD, EMPTY, PUSH_A0, EMPTY, EMPTY, RETURN]),
        // r7 can name the frame of an earlier link, and with it the place of the return address.
        ("pointer", vec![POP_A1, EMPTY, SPILL, EMPTY, EMPTY, RETURN]),
    ] {
        let (c, h) = exported(&format!("own-pc-back-{name}"), &calls_onward(near_call(2, 0), &[], &rest));
        assert!(h.contains("sub_4a(") && c.contains("sub_4a("), "{name}: {h}\n{c}");
    }
    for (name, rest) in [
        ("saved", vec![POP_A1, PUSH_A1, EMPTY, EMPTY, POP_A1, STORE_A1, RETURN]),
        ("framed", vec![POP_A1, LINK, EMPTY, EMPTY, SPILL, EMPTY, EMPTY, RELOAD, EMPTY, LEAVE, EMPTY, EMPTY, RETURN]),
    ] {
        let (c, h) = exported(&format!("own-pc-{name}"), &calls_onward(near_call(2, 0), &[], &rest));
        assert!(!h.contains("sub_4a("), "{name}: {h}\n{c}");
    }
}

/// A callee can hand back the address that it found in a register. It keeps the caller's
/// return address.
#[test]
fn a_call_behind_a_pc_read_can_hand_the_address_back() {
    for (name, last, stays) in [("push", PUSH_A0, true), ("drop", EMPTY, false)] {
        // 0x4a: pop(a1); call 0x60; ...; return
        let mut code = calls_onward(near_call(2, 0), &[], &[POP_A1, call(0x60 - 0x4c), last, EMPTY, EMPTY, RETURN]);
        code.resize(0x20, N);
        code.extend([OR_A1, RETURN, EMPTY, EMPTY].concat());
        let (c, h) = exported(&format!("own-pc-callee-{name}"), &code);
        assert_eq!(h.contains("sub_4a("), stays, "{name}: {h}\n{c}");
    }
}

/// A jump by the address can go anywhere, also to a return that takes it. With its targets
/// stated, each of them is followed.
#[test]
fn a_jump_by_the_pc_needs_its_targets() {
    // 0x4a: pop(a1); a0 |= a1; nop; 0x50: goabs(a0); nop; 0x54: return; 0x56: push(a0); return
    let rest = [POP_A1, OR_A1, EMPTY, [0x2bc900, N], EMPTY, RETURN, PUSH_A0, EMPTY, EMPTY, RETURN];
    let file = write("own-pc-jump", &raw(&calls_onward(near_call(2, 0), &[], &rest)));
    for (targets, stays) in [(None, true), (Some("jumptable 0x50 0x54"), false), (Some("jumptable 0x50 0x54 0x56"), true)] {
        let mut options = RAW.to_vec();
        if let Some(targets) = targets { options.extend(["--assert-strict", "--assert", targets]); }
        let (c, h, _) = export(&file, &options);
        assert_eq!(h.contains("sub_4a("), stays, "{targets:?}: {h}\n{c}");
        assert_eq!(c.contains("relocated"), !stays, "{targets:?}: {c}");
    }
    std::fs::remove_file(file).unwrap();
}

/// A declaration says that a function starts at the target, whatever the call looks like.
#[test]
fn a_declared_target_of_a_pc_read_stays_a_function() {
    let file = write("own-pc-declared", &raw(&calls_onward(near_call(2, 0), &[], &[POP_A1, STORE_A1, RETURN])));
    let (c, h, _) = export(&file, &[&RAW[..], &["--define-function", "0x4a"]].concat());
    std::fs::remove_file(file).unwrap();
    assert!(h.contains("sub_4a(") && function(&c, "sub_40").contains("sub_4a("), "{h}\n{c}");
}

/// Another call of the same address is a claim of its own.
#[test]
fn the_target_of_a_pc_read_can_still_be_a_function() {
    let mut code = calls_onward(near_call(2, 0), &[], &[POP_A1, STORE_A1, RETURN]);
    code.resize(0x20, N);
    code.extend(call(0x4a - 0x60));
    code.extend(RETURN);
    let (_, h) = exported("own-pc-shared", &code);
    assert!(h.contains("sub_4a("), "{h}");
}

/// `nop; goto` back to the nop.
const FOREVER: [u32; 2] = [0xabec00, 0x2b1ff8];

/// The body of an endless function reads nothing, so only its callers show that
/// it takes a status. A returning function with the same call is left alone.
#[test]
fn an_endless_function_takes_what_its_callers_place() {
    let kept = [
        &[0x31aba0, N][..], &call(8), &[0x31aa1a, N], &call(8), &RETURN, // a5h = a0l; call 0x4a; a0l = a5h; call 0x4e
        &SEVEN, &RETURN, &FOREVER,
    ].concat();
    let one = &["unsigned int a0"][..];
    let two = &["unsigned int a0", "unsigned int a1"][..];
    for (name, code, callee, parameters, passed) in [
        ("endless-constant", [&SEVEN[..], &call(4), &RETURN, &FOREVER].concat(), "sub_46", one, &["7"][..]),
        ("endless-kept", kept, "sub_4e", one, &["a0"]),
        // a0l = 1; a0h = 2
        ("endless-two", [&[0xb18002, 0x319004][..], &call(4), &RETURN, &FOREVER].concat(), "sub_46", two, &["1", "2"]),
        // a0h = 9. The word below it is the caller's own, and taken all the same.
        ("endless-below", [&[0x319012, N][..], &call(4), &RETURN, &FOREVER].concat(), "sub_46", two, &["a0", "9"]),
    ] {
        let file = write(name, &raw(&code));
        let (c, h, _) = export(&file, &RAW);
        std::fs::remove_file(file).unwrap();
        assert_eq!(arguments(&h, callee), parameters, "{name}: {h}");
        assert!(function(&c, callee).contains(&format!("void {callee}({})", parameters.join(","))), "{name}: {c}");
        assert_eq!(arguments(function(&c, "sub_40"), callee), passed, "{name}: {c}");
    }
    let (_, h) = exported("returning-constant", &[&SEVEN[..], &call(4), &RETURN, &[N, N], &RETURN].concat());
    assert!(arguments(&h, "sub_46").is_empty(), "{h}");
}

/// The register still holds the caller's own parameter, or what an earlier call
/// returned, and nothing shows that either was meant for the endless function.
#[test]
fn a_leftover_is_no_parameter_of_an_endless_function() {
    let own = [&[0x900005, 0xc3608e][..], &call(4), &RETURN, &FOREVER].concat(); // *(r3+5) = a0l
    let result = [&call(6)[..], &call(8), &RETURN, &SEVEN, &RETURN, &FOREVER].concat();
    for (name, code, callee) in [("endless-own", own, "sub_46"), ("endless-result", result, "sub_4a")] {
        let (_, h) = exported(name, &code);
        assert!(arguments(&h, callee).is_empty(), "{name}: {h}");
    }
}

/// Two callers that pass different slots do not state one list.
#[test]
fn callers_that_disagree_state_no_parameter() {
    let code = [
        &SEVEN[..], &call(12), &RETURN, &[N, N], // 0x40: a0l = 7
        &[0xb18002, 0x319004], &call(4), &RETURN, &FOREVER, // 0x48: a0l = 1; a0h = 2
    ].concat();
    let file = write("endless-disagree", &raw(&code));
    let (c, h, _) = export(&file, &[&RAW[..], &["--define-function", "0x48"]].concat());
    std::fs::remove_file(file).unwrap();
    assert_eq!(arguments(function(&c, "sub_40"), "sub_4e"), ["7"], "{c}");
    assert_eq!(arguments(function(&c, "sub_48"), "sub_4e"), ["1", "2"], "{c}");
    assert!(arguments(&h, "sub_4e").is_empty(), "{h}");
}

/// A conditional placement must survive the join. A value copied from another
/// register is a placement too, even when it is itself an input.
#[test]
fn a_placed_half_survives_a_join_before_an_ignored_position() {
    for (name, head) in [
        ("conditional", [0xb1a280, 0x281c0c, 0xb19012, N]), // if (r0 != 0) a0h = 9
        ("moved", [0xb1a210, N, N, N]), // a0h = rn0
    ] {
        let code = [
            &head[..], &[0xb18002, N, 0xb18206, N], &call(4), &RETURN,
            &[0x910005, 0xc3608e, 0x900006, 0xc3608e], &RETURN,
        ].concat();
        let (body, _) = exported(name, &code);
        let args = arguments(&body, "sub_4c");
        assert_eq!(args.len(), 3, "{body}");
        assert_ne!(args[1], "0", "{body}");
    }
}

/// The middle argument is ignored only at a returning leaf. The first callee
/// passes it to a second function, which adds it to the low word.
#[test]
fn a_forwarded_half_is_not_padding() {
    let code = [
        &[0xb18002, N, 0xb18206, N][..], &call(4), &RETURN,
        &[0x910005, 0xc3608e, 0x900006, 0xc3608e], &call(4), &RETURN,
        &ADD_HALVES, &[0x900006, 0xc3608e], &RETURN,
    ].concat();
    let (body, _) = exported("forwarded-half", &code);
    let args = arguments(&body, "sub_48");
    assert_eq!(args.len(), 3, "{body}");
    assert_ne!(args[1], "0", "{body}");
}

/// A word left by a previous return, even the same call on the next trip, does
/// not become the middle argument. A real pointer result still comes from r0.
#[test]
fn a_dead_half_does_not_choose_an_earlier_calls_result() {
    // Set a0l and a1l, call 0x4c, then repeat if r0 is nonzero.
    let words = [0xb18002, N, 0xb18206, N];
    let helper = [0x910005, 0xc3608e, 0x900006, 0xc3608e];
    let code = [&words[..], &call(8), &[0xb1a280, 0x281fe4], &RETURN, &[N, N], &helper, &RETURN].concat();
    let (body, _) = exported("loop-gap", &code);
    assert_eq!(arguments(&body, "sub_4c")[1], "0", "{body}");

    // call 0x50 (returns r0); set both live words; call 0x58 (reads *r0).
    let code = [
        &call(16)[..], &words, &call(18), &RETURN, &[N; 6],
        &[0x8f3000, 0xc26282, N, N, N, N], &RETURN, &ADD_POINTEE, &helper, &RETURN,
    ].concat();
    let (body, h) = exported("pointer-then-gap", &code);
    let args = arguments(&body, "sub_58");
    assert_eq!(args.len(), 4, "{h} {body}");
    assert_eq!(args[2], "0", "{body}");
    assert!(h.contains("void * sub_50("), "{h}");
    assert!(body.contains(&format!("{} = sub_50(", args[0])), "{body}");
}

#[test]
fn a_caller_reads_only_the_upper_word_of_a_returned_long() {
    // call 0x48; *r5 = a0h + a5h; return. The leaf copies a2 into a0.
    let high = [0x12571a, N];
    let long = [0x31d044, N];
    let caller = [&call(8)[..], &high, &RETURN, &[N, N]].concat();
    // In the second leaf the branch goes to 0x4e. It copies the input
    // a0l to a1h, then to a0h in the return slot.
    let forwarded = [0xb1a280, 0x281c14, 0x31d044, N, 0x2bd800, N, 0x30a060, 0x31ab20, 0x2bd802, 0x31ab12, N, N];
    for (name, code) in [
        ("high-only", [&caller[..], &long, &RETURN].concat()),
        ("high-forwarded", [&caller[..], &forwarded].concat()),
        // Also store r0 through r3. A read of r0 does not make the call return a pointer.
        ("high-pointer", [&call(8)[..], &high, &[0xb140c0, N], &RETURN, &long, &RETURN].concat()),
    ] {
        let (body, h) = exported(name, &code);
        assert!(h.contains("long sub_48("), "{name}: {h}");
        assert!(body.lines().any(|line| line.contains("ADD5(") && line.contains("sub_48(") && line.contains(">> 0x10")), "{name}: {body}");
    }

    // A low-word result says nothing about the high word beside it.
    let code = [&caller[..], &SEVEN, &RETURN].concat();
    let (body, h) = exported("short-high", &code);
    assert!(h.contains("int sub_48("), "{h}");
    assert!(body.lines().any(|line| line.trim_start().starts_with("sub_48(")), "{body}");
}

/// Popped address registers are still in flight at `leave` and `return`. That hides
/// neither the result loaded in front of them nor its other uses.
#[test]
fn a_result_loaded_before_the_epilogue_pops_is_returned() {
    let pops = [0x30261c, N, 0x302616, N]; // pop(rn6); pop(rn3)
    // link(r7, -5); push(rn3); push(rn6), and in the end leave(r7); return
    let framed = |body: &[u32], pops: &[u32]| {
        let pushes: &[u32] = if pops.is_empty() { &[] } else { &[0x302716, N, 0x30271c, N] };
        [&[0xbffffb, 0xc6029f][..], pushes, body, pops, &[0x2c580e, N], &RETURN].concat()
    };
    // a0 |= a1; a1 <<= 8; *(long*)(r7-3) = a0; *(long*)(r7-1) = a1; a0 = *(long*)(r7-3)
    let low = [0x6b0c02, N, 0x3e0910, N, 0x8800fd, 0xc3619e, 0x8900ff, 0xc3619e, N, N, N, N, 0xa700fd, 0xc36221];
    let high = [0xa700ff, 0xc36225]; // a1 = *(long*)(r7-1)
    let store = [0x880060, 0xc361e2, 0x890062, 0xc361e2]; // *(long*)0x60 = a0; *(long*)0x62 = a1
    let pair = [&low[..], &high].concat();
    for (name, code, result) in [
        ("pair-pops", framed(&pair, &pops), "xunknown8"),
        ("pair-plain", framed(&pair, &[]), "xunknown8"),
        // Stored as well, so the registers only hold what is left of it.
        ("pair-stored", framed(&[&pair[..], &store].concat(), &pops), "void"),
        // The arguments are still where they came.
        ("pair-left", framed(&store, &pops), "void"),
        // One way sets both, and the other leaves the arguments: a2h = r0; if (eq1) skip.
        ("pair-one-way", framed(&[&[0xb1a280, N, 0x281c48, N][..], &pair].concat(), &pops), "void"),
        // a0 |= a1; *(long*)0x60 = a0; a0l = 7: a0h is left over.
        ("low-word", framed(&[0x6b0c02, N, 0x880060, 0xc361e2, SEVEN[0], N], &pops), "void"),
        // push(a0); a0 |= a1; *(long*)0x60 = a0; pop(a0): the caller's value is back.
        ("restored", framed(&[0x303780, N, 0x6b0c02, N, 0x880060, 0xc361e2, 0x303380, N], &pops), "void"),
        // The pair, but of the second long only a1l = *(r7-1).
        ("short-pair", framed(&[&low[..], &[0xa700ff, 0xc36244]].concat(), &pops), "void"),
        // The same with nothing in a0 before: the word is the whole result.
        ("only-word", framed(&[&store[..2], &SEVEN].concat(), &pops), "int"),
        // a2h = 6; *r0++ = a2h: the stepped pointer is nobody's result.
        ("pointer-step", framed(&[0xb1940c, 0x315214], &pops), "void"),
    ] {
        let (body, h) = exported(name, &code);
        assert!(h.lines().any(|line| line.starts_with(&format!("{result} sub_40("))), "{name}: {h}\n{body}");
    }
}

/// One arm loads the pair and returns it. The other gets it from a call, and sometimes
/// passes it to a second one.
#[test]
fn a_pair_forwarded_on_some_paths_is_returned_whole() {
    // link(r7, -5); push(a5); a5h = r0; *(long*)(r7-3) = a0; *(long*)(r7-1) = a1
    let mut code = vec![0xbffffb, 0xc6029f, 0x30378a, N, 0xb1a340, N, 0x8800fd, 0xc3619e, 0x8900ff, 0xc3619e];
    // a2h = r0; if (eq1) goto the calls; a0 = *(long*)(r7-3); a1 = *(long*)(r7-1); goto the end
    code.extend([0xb1a280, N, 0x281c28, N, N, N, 0xa700fd, 0xc36221, 0xa700ff, 0xc36225, 0x2b0050, N]);
    let leaf = 0x40;
    code.extend(call(leaf - code.len() as i32)); // cast: a few words
    code.extend([0xea37ba, N, 0x281c10, N]); // a5h |= a5h; if (eq1) goto the end
    code.extend(call(leaf - code.len() as i32));
    code.extend([0xb0338a, N, 0x2c580e, N]); // pop(a5); leave(r7)
    code.extend(RETURN);
    code.resize(leaf as usize, N);
    // The leaf computes both longs and returns them from its frame.
    code.extend([0xbffffb, 0xc6029f, 0x6b0c02, N, 0x3e0910, N, 0x8800fd, 0xc3619e, 0x8900ff, 0xc3619e]);
    code.extend([N, N, N, N, 0xa700fd, 0xc36221, 0xa700ff, 0xc36225, 0x2c580e, N]);
    code.extend(RETURN);
    let file = write("halved", &raw(&code));
    let (c, h, _) = export(&file, &RAW);
    std::fs::remove_file(file).unwrap();
    assert!(h.contains("xunknown8 sub_80("), "{h}");
    assert!(h.contains("xunknown8 sub_40("), "{h}\n{c}");
}

/// The helper computes in `a1` between a push and a pop of it. Its caller adds 1 to `a1` on one path,
/// and the caller of that one stores both longs and tests `a2l`, which neither writes.
#[test]
fn a_register_that_a_callee_keeps_lives_across_the_call() {
    const PUSH: [u32; 2] = [0xb02752, 0x303782]; // push(gb1); push(a1)
    const WORK: [u32; 2] = [0x20e820, 0x20e870]; // a0l = abs(a0l) || a1l = abs(a0h)
    const POP: [u32; 2] = [0x120202, 0x303382]; // a0l += a1l || pop(a1)
    const GUARD: [u32; 2] = [0xb02652, 0x2bd800]; // pop(gb1); return
    const LAST: usize = 0x40;
    const MIDDLE: usize = 0x20;
    let export_with = |name: &str, leaf: &[[u32; 2]]| {
        // call the middle; cmp(a2l,4); if (eq1) skip *(long*)0x60 = a0; *(long*)0x62 = a1
        let mut code = call(MIDDLE as i32).to_vec(); // cast: small
        code.extend([0x8f0004, 0xc2424a, 0x281c18, N]);
        code.extend([0x880060, 0xc361e2, 0x890062, 0xc361e2]);
        code.extend(RETURN);
        code.resize(MIDDLE, N);
        for at in [MIDDLE, MIDDLE + 2] { code.extend(call((LAST - at) as i32)); } // cast: small
        // cmp(a2l,4); ce1 = static(m1); a0l = 0x900; a0h ^= a0h; ifexe(ce1) a1 = inc(a1)
        code.extend([0x8f0004, 0xc2424a, 0x80003c, 0xcde0d8, 0x800900, 0xc64240, 0xee2310, N]);
        code.extend([N, N, N, N, 0x21bc13, N]);
        code.extend(RETURN);
        code.resize(LAST, N);
        code.extend(leaf.concat());
        code.extend([N; 8]);
        let file = write(name, &raw(&code));
        let (c, h, _) = export(&file, &RAW);
        std::fs::remove_file(file).unwrap();
        (c, h)
    };
    // `a1` itself has to come back, whole, from words that nothing else can have written.
    for (name, leaf, kept) in [
        ("saved", vec![PUSH, WORK, [N, N], POP, GUARD], true),
        ("untouched", vec![SEVEN, RETURN], true),
        ("only-returns", vec![RETURN], false), // what a stub looks like
        ("not-popped", vec![PUSH, WORK, [N, N], [0x120202, 0x303384], GUARD], false), // pop(a2)
        // a1 comes back, and the byte above it is the one that the helper sets.
        ("no-guard", vec![[N, 0x303782], WORK, [N, N], POP, [N, 0x2bd800]], true),
        ("too-early", vec![[0xb03782, 0x303382], RETURN], false), // the push is still in flight
        // *r0++ = a2h: another pointer is taken not to reach the saved words.
        ("other-pointer", vec![PUSH, WORK, [0x315214, N], [N, N], POP, GUARD], true),
        // r0 == sp; *r0++ = a2h: this one does.
        ("stored-over", vec![PUSH, WORK, [N, N], [0x2c3e00, N], [0x315214, N], [N, N], POP, GUARD], false),
        // *r1 = r0, with the caller's r0 and with sp in it. Then an address in the frame is
        // out, and any store can go through it.
        ("not-escaped", vec![PUSH, WORK, [N, N], [N, N], [N, N], [0x314040, N], [N, N], POP, GUARD], true),
        ("escaped", vec![PUSH, WORK, [N, N], [0x2c3e00, N], [N, N], [0x314040, N], [N, N], POP, GUARD], false),
    ] {
        let (c, h) = export_with(name, &leaf);
        assert_eq!(h.contains("xunknown8 sub_60("), kept, "{name}: {h}\n{c}");
        if kept {
            // The function between adds 1 to all of `a1`, so it can set the byte in any case.
            assert_eq!(function(&c, "sub_80").contains("resultGuard1 = "), name == "no-guard", "{name}: {c}");
            let first = function(&c, "sub_40");
            assert!(first.contains("sub_60(") && first.contains(",4)"), "{name}: {first}");
        }
    }
}

/// All that the helper does stands in the slots of its `return`, and it leaves `r0` alone.
/// Its caller hands the same pointer to it twice, so the helper returns nothing.
#[test]
fn a_pointer_survives_a_helper_that_works_in_the_slots_of_its_return() {
    // nop || return {2}; a0l = 0x4c0; *(r0+0x15) |= a0l
    let helper = [N, 0x2bd804, 0x8004c0, 0xc64240, 0x900015, 0xe21882];
    let file = write("return-slots", &raw(&[&call(6)[..], &call(4), &RETURN, &helper].concat()));
    let (c, h, _) = export(&file, &RAW);
    std::fs::remove_file(file).unwrap();
    assert!(h.contains("void sub_46("), "{h}\n{c}");
    let caller = function(&c, "sub_40");
    assert_eq!(caller.matches("  sub_46(a0);").count(), 2, "{caller}");
}

/// The caller's store stands in the last slot of the call, so it is still on its way when the
/// helper starts. A helper that never touches `a1` keeps it all the same. One that pushes and
/// pops it does so in TASKING C, where the store lands at the call. In portable C the store
/// could land on the pushed word.
#[test]
fn a_store_on_its_way_can_only_hit_what_a_callee_pushed() {
    const PUSHES: &[u32] = &[0x303782, N, 0x20e820, 0x20e870, N, N, 0x303382, N]; // a1l = abs(a0h) between
    const LEAVES: &[u32] = &[0x20e820, N]; // a0l = abs(a0l)
    const STORE: [u32; 2] = [0x900005, 0xc36082]; // *(r0+5) = a0l
    for (slots, dialect, helper, kept) in [
        ([N, N, STORE[0], STORE[1]], "portable", LEAVES, true),
        ([N, N, STORE[0], STORE[1]], "portable", PUSHES, false),
        ([N, N, N, N], "portable", PUSHES, true),
        ([N, N, STORE[0], STORE[1]], "tasking", LEAVES, true),
        ([N, N, STORE[0], STORE[1]], "tasking", PUSHES, true),
    ] {
        // a1l = a0l; call the helper {2}; *0x60 = a1l
        let [low, high] = call(0x1e); // from 0x42 to 0x60
        let mut code = vec![0x31aa20, N, low, high | 2 << 11];
        code.extend(slots);
        code.extend([0x910060, 0xc360e2]);
        code.extend(RETURN);
        code.resize(0x20, N);
        code.extend(helper);
        code.extend(RETURN);
        code.extend([N; 8]);
        let file = write("late-store", &raw(&code));
        let (c, _, _) = export(&file, &[&RAW[..], &["--option", "carmelc", dialect]].concat());
        std::fs::remove_file(file).unwrap();
        let body = function(&c, "sub_40");
        assert_eq!(!body.contains("// a1l"), kept, "{slots:x?} {dialect} {helper:x?}: {body}");
    }
}

/// The second helper calls through a pointer, so only a directive says that it keeps `a1`. The
/// first one pushes and pops it, which is looked up only for a register that is read later.
#[test]
fn a_stated_register_is_asked_of_the_calls_before_it() {
    let mut code = vec![0x31aa20, N]; // a1l = a0l
    code.extend(call(0x1e)); // from 0x42 to 0x60
    code.extend(call(0x2c)); // from 0x44 to 0x70
    code.extend([0x910060, 0xc360e2]); // *0x60 = a1l
    code.extend(RETURN);
    code.resize(0x20, N);
    code.extend([0x303782, N, 0x20e820, 0x20e870, N, N, 0x303382, N]); // push(a1); a1l = abs(a0h); pop(a1)
    code.extend(RETURN);
    code.resize(0x30, N);
    code.extend([0x2bcb10, N]); // callabs(a1)
    code.extend(RETURN);
    code.extend([N; 8]);
    let file = write("stated-kept", &raw(&code));
    for (stated, kept) in [(&["--assert", "keeps 0x70 a1"][..], true), (&[], false)] {
        let (c, _, _) = export(&file, &[&RAW[..], stated].concat());
        assert_eq!(!function(&c, "sub_40").contains("// a1l"), kept, "{c}");
    }
    std::fs::remove_file(file).unwrap();
}

/// The helper reads `*r0`, and its caller stores through the same `r0` afterwards. That
/// store does not take the argument from the call, whether the helper is exported or not.
#[test]
fn a_kept_pointer_is_still_an_argument_of_the_call() {
    let mut code = vec![0x800004, 0xc04080]; // r0 == r0+4
    code.extend(call(0x1e));
    code.extend([0x900005, 0xc36082]); // *(r0+5) = a0l
    code.extend(RETURN);
    code.resize(0x20, N);
    code.extend([0xa00000, 0xc36240]); // a0l = *r0
    code.extend(RETURN);
    code.extend([N; 8]);
    let file = write("kept-pointer", &raw(&code));
    let selection = [&RAW[..5], &["--addr", "0x40"]].concat();
    for options in [&RAW[..], &selection] {
        let (c, _, _) = export(&file, options);
        let body = function(&c, "sub_40");
        let passed = arguments(body.split_once("\n{").unwrap().1, "_60");
        assert!(passed.len() == 1 && passed[0].contains("a0"), "{options:?}: {body}");
        assert!(body.contains("+ 5)") || body.contains("+ 9)") || body.contains("[5]"), "{options:?}: {body}");
    }
    std::fs::remove_file(file).unwrap();
}

/// `rn5` lives across a helper with a block inside a block that never names it. The end of a
/// block is a computed jump, and only a proven start says that the helper gets to its return.
#[test]
fn a_register_that_a_nested_block_leaves_alone_lives_across_the_call() {
    const TO_RN5: u32 = 0x3135a0; // rn5 = a0l
    const INC: u32 = 0x21ac20; // a0l = inc(a0l)
    let blocks_of = |outer: u32, inner: u32, second: u32, body: u32| {
        // repeat (outer) block { nop; repeat (inner) block {2} { body; nop } nop }; return
        let mut code = vec![0x2a0038 | outer << 8, N, N, second, 0x2a0022 | inner << 8, N, N, N, N, N, body, N, N, N, N, N];
        code.extend(RETURN);
        code
    };
    let blocks = |second, body| blocks_of(3, 7, second, body);
    // cmp(a0,a2); if (lt1) return {5}; five empty issues; body; return
    let early = |body| [&[0x209d04, N, 0x2be095, N][..], &[N; 10], &[body, N], &RETURN].concat();
    const LATE: [u32; 2] = [0x313560, N]; // rn3 = a0l
    const EARLY: [u32; 2] = [0x2c3b8a, N]; // rn6 == r5
    const EMPTY: [u32; 2] = [N, N];
    for (name, slots, leaf, kept) in [
        ("loop-keeps", [EMPTY; 3], blocks(N, INC), true),
        ("loop-writes", [EMPTY; 3], blocks(N, TO_RN5), false),
        // The end of a block of one pass never goes back, but it is one of the helper's own.
        ("loop-keeps-once", [EMPTY; 3], blocks_of(1, 1, N, INC), true),
        ("loop-keeps-outer-once", [EMPTY; 3], blocks_of(1, 7, N, INC), true),
        ("loop-keeps-inner-once", [EMPTY; 3], blocks_of(3, 1, N, INC), true),
        ("loop-writes-once", [EMPTY; 3], blocks_of(1, 1, N, TO_RN5), false),
        ("loop-writes-inner-once", [EMPTY; 3], blocks_of(3, 1, N, TO_RN5), false),
        // What follows a return that can be skipped still belongs to the helper.
        ("early-return-keeps", [EMPTY; 3], early(INC), true),
        ("early-return-writes", [EMPTY; 3], early(TO_RN5), false),
        ("loop-popped-start", [EMPTY; 3], blocks(0x303204, INC), false), // pop(lsa)
        // The late write has landed at the call, and in the next two it has not.
        ("loop-after-slots", [LATE, EARLY, EARLY], blocks(N, INC), true),
        ("loop-late-slot", [EMPTY, EMPTY, LATE], blocks(N, INC), false),
        ("loop-later-slot", [EMPTY, LATE, EARLY], blocks(N, INC), false),
        // The first issue of the helper still reads the old a0l.
        ("loop-old-operand", [LATE, EARLY, [INC, N]], blocks(N, INC), false),
    ] {
        // rn5 = a0l; call {3}; a0l = rn5; return
        let mut code = vec![TO_RN5, N, N, N, N, N, N, N];
        let [low, high] = call(0x18);
        code.extend([low, high | 3 << 11]);
        code.extend(slots.concat());
        code.extend([0x31a01a, N]);
        code.extend(RETURN);
        code.resize(0x20, N);
        code.extend(leaf);
        code.extend([N; 8]);
        let (c, h) = exported(name, &code);
        let result = c.lines().find_map(|line| line.trim().strip_prefix("return ")?.strip_suffix(';')).unwrap();
        let assignment = format!("{result} = a0;");
        let set = result == "a0" || c.lines().any(|line| line.trim() == assignment);
        assert_eq!(set, kept, "{name}: {h}\n{c}");
    }
}

/// `sub_40` adds `a1` to `a0` and calls `sub_48`, which does the same: it hands
/// `a1` on without setting it.
#[test]
fn a_function_decompiled_alone_passes_what_its_callee_reads() {
    let code = "020c9300ec2b0600800082cfc000be00ec2b00d82b00ec2b020c9300ec2b00d82b00ec2b";
    let bytes: Vec<u8> = (0..code.len()).step_by(2).map(|i| u8::from_str_radix(&code[i..i + 2], 16).unwrap()).collect();
    let alone = |name: &str, bytes: &[u8], options: &[&str]| {
        let file = write(name, bytes);
        let mut argv = vec!["decompile", file.to_str().unwrap(), "0x40", "--addr"];
        argv.extend(&RAW[..5]);
        argv.extend(options);
        let (c, stderr, status) = common::run_kuna(&argv);
        assert_eq!(status, 0, "{stderr}\n{c}");
        std::fs::remove_file(file).unwrap();
        c
    };
    let c = alone("alone", &bytes, &[]);
    assert!(c.lines().any(|line| line.trim().starts_with("sub_48(") && line.ends_with(",a1);")), "{c}");
    assert!(!c.contains("Arguments guessed"), "{c}");
    // Without the callee's code nothing says that it takes a1.
    let cut = &bytes[..8 * 3];
    let c = alone("alone-cut", cut, &[]);
    assert!(c.contains("Arguments guessed from the call, the code is not loaded: sub_48"), "{c}");
    // sub_48 is `goabs(*(long*)0x22c)`: the function in the table may take the 7.
    let table = [&SEVEN[..], &call(6), &RETURN, &[N, N], &[0xb8022c, 0xcf4001]].concat();
    let c = alone("alone-table", &raw(&table), &[]);
    assert!(c.contains("Arguments guessed from the call, the parameters are not known: sub_48"), "{c}");
    assert!(c.contains("sub_48(7"), "{c}");
    let prototype = "prototype 0x48 void sub_48(long a0, long a1)";
    let declared = ["--define-function", "0x48", "--assert-strict", "--assert", prototype];
    let c = alone("alone-declared", cut, &declared);
    assert!(!c.contains("Arguments guessed") && c.contains(",a1);"), "{c}");
}

/// ccarm code of `int data(int *q) { int *p = slot(q + 1); return p[1] + p[2]; }` and of
/// `long wide(int n) { long r = tab->l(cells, cells + 2, n); keep = r; return r + 1; }`
#[test]
fn an_indirect_call_is_typed_by_the_register_of_its_result() {
    let image = |name: &str, code: &str| {
        let bytes: Vec<u8> = (0..code.len()).step_by(2).map(|i| u8::from_str_radix(&code[i..i + 2], 16).unwrap()).collect();
        write(name, &bytes)
    };
    let data = image(
        "indirect-data",
        "5a27b000812c8a373000ec2b50eeb83562c300ecab50cb2b0100a04062c30200a06862c38a33301402125a26b000d82b",
    );
    // The body adds to the result, so it holds a number. C returns that in a0l.
    let declared = [&RAW[..], &["--assert-strict", "--assert", "prototype 0x40 int sub_40(int *q)"]].concat();
    let (c, _, _) = export(&data, &declared);
    assert!(c.contains("(*(void *(*)("), "{c}");
    assert!(!c.contains("(code *)"), "{c}");
    // Without the declaration a0l may hold an argument of the caller that slot takes.
    let (c, _, _) = export(&data, &RAW);
    assert!(c.contains("(*(code *)"), "{c}");
    // The same for `int *p = slot(); return p[1] + p[n];`, where a0l holds n.
    let none = image(
        "indirect-none",
        "0c27b01c27305a2730c035318a373000ec2b0500b83562c300ecab50cb2b0100a04062c38039acacac318a33301402125a26b01c26300c26b000d82b",
    );
    let (c, _, _) = export(&none, &RAW);
    assert!(c.contains("(*(code *)"), "{c}");
    // ccarm code of `int kres(int n) { return ((int (*)(int))0x3000)(n) + 1; }`: no
    // instruction names a0l, and a call without the argument returned 18644 for 32.
    let forwarded = image("indirect-forwarded", "5a27b08a37300030805442c6009ab100ec2b50cb2b00ec2b20ac218a33305a26b000d82b");
    let (c, _, _) = export(&forwarded, &RAW);
    assert!(c.contains("(*(code *)0x3000)()"), "{c}");
    // The saved long takes the eight bits above the result with it. No C type of the
    // call returns them, so they come from `callGuard0`.
    let wide = image(
        "indirect-wide",
        "0700b89462c25a27b08a37308ada3100ec2b0a008f8262c20c008f9262c250cb2b00ec2b000088e261c38a333000bc215a26b000d82b",
    );
    let (c, _, _) = export(&wide, &RAW);
    assert!(c.contains("(*(unsigned long (*)(void *,void *))"), "{c}");
    assert!(c.contains("callGuard0()"), "{c}");
}

/// `void push(int *f, int value) { int i; for (i = 8; i > 0; i--) f[i] = f[i - 1]; f[0] = value; }`
/// writes `r5` before it reads it. Only a write of `r5` that is still in flight at the entry
/// would win, so neither the function nor its caller has a parameter for it.
#[test]
fn a_register_that_only_a_pending_write_lets_through_is_no_argument() {
    let push = [
        0x319410, 0x2c3970, 0xabec00, 0x2a9438, 0xb135b4, 0x2bec00, 0xabec00, 0x31ac2a, 0x2c328a, 0x212eb4, 0x316404, N, 0xb15000,
        0x2bd800,
    ];
    let mut code = [&call(0x20)[..], &RETURN].concat();
    code.resize(0x20, N);
    code.extend(push);
    code.extend([N; 8]);
    let file = write("pending-pointer", &raw(&code));
    let (c, h, _) = export(&file, &RAW);
    std::fs::remove_file(file).unwrap();
    for name in ["sub_60", "sub_40"] {
        assert_eq!(arguments(&h, name).len(), 2, "{name}: {h}\n{c}");
    }
    assert!(function(&c, "sub_60").contains("entryR5()"), "{c}");
}

/// `a0 << 8 >> 8` drops the guard byte, so nobody has to supply it.
#[test]
fn a_shift_to_the_left_asks_for_no_guard_byte_that_it_drops() {
    // call 0x60; *(r0+5) = a0l; return
    let mut code = [&call(0x20)[..], &[0x900005, 0xc36082], &RETURN].concat();
    code.resize(0x20, N);
    // a0 <<= 8; a0 <<= -8; return
    code.extend([0xbe0010, 0x3e00f0, N, N]);
    code.extend(RETURN);
    code.extend([N; 8]);
    let file = write("shift-drops-guard", &raw(&code));
    let (c, h, _) = export(&file, &RAW);
    std::fs::remove_file(file).unwrap();
    assert!(!c.contains("entryGuard"), "{h}\n{c}");
}

#[test]
fn self_subtraction_to_memory_needs_no_guard_even_for_the_flags() {
    // TASKING assumes zero ECFG. With dynamic modes the saturation
    // expression can still contain both full operands in the emitted C.
    let mut options = RAW.to_vec();
    options.extend(["--option", "carmelc", "tasking"]);
    for (store, needs_guard) in [(0x033200, false), (0x033202, true)] {
        // *(long*)r4 = a0 - (a0 or a1) || r0 == r0+1
        let code = [&call(8)[..], &[0x900005, 0xc36082], &RETURN, &[N, N, store, 0x2c2002], &RETURN].concat();
        let file = write("subtract-to-memory", &raw(&code));
        let (c, _, _) = export(&file, &options);
        std::fs::remove_file(file).unwrap();
        assert_eq!(c.contains("entryGuard0"), needs_guard, "{c}");
        assert_eq!(c.contains("entryGuard1"), needs_guard, "{c}");
        if !needs_guard {
            assert!(function(&c, "sub_48").contains(" = 0;"), "{c}");
        }
    }
}

/// A test of bit 15 reads one byte of the accumulator, so it asks for no guard byte.
#[test]
fn a_bit_test_asks_for_no_guard_byte_of_its_accumulator() {
    // call 0x60; *(r0+5) = a0l; return
    let mut code = [&call(0x20)[..], &[0x900005, 0xc36082], &RETURN].concat();
    code.resize(0x20, N);
    // testbit(a0,0xf); if (eq1) skip a0l = 7; return
    code.extend([0x30f01e, N, 0x281c18, N]);
    code.extend([SEVEN, [N, N]].concat());
    code.extend(RETURN);
    code.extend([N; 8]);
    let file = write("bit-test", &raw(&code));
    let (c, h, _) = export(&file, &RAW);
    std::fs::remove_file(file).unwrap();
    assert!(!c.contains("entryGuard") && !c.contains("resultGuard"), "{h}\n{c}");
}

/// A sum of 40 bits also sets flags and extends the sign of its operands, but its low word
/// depends on their guard bytes only if it saturates. A product with an unsigned factor
/// never does, and a signed one does not in a mode that the function itself sets to 0.
#[test]
fn a_sum_asks_for_a_guard_byte_only_where_it_can_saturate() {
    const SIGNED: u32 = 0xa889a1;
    const UNSIGNED: u32 = 0xaa89a1;
    for (product, mode, asks) in [(UNSIGNED, None, false), (SIGNED, None, true), (SIGNED, Some(4), true), (SIGNED, Some(0), false)] {
        // call 0x60; *(r0+5) = a0l; return
        let mut code = [&call(0x20)[..], &[0x900005, 0xc36082], &RETURN].concat();
        code.resize(0x20, N);
        // ecfg = mode; a1l = 0x4d6; a1 += a0l * 0xf; a0l = a1l; cmp(a2l,4); if (eq1) skip a0l = 7; return
        code.extend(mode.map_or([N, N], |mode| [0x800000 | mode, 0xc64300]));
        code.extend([N, N, N, N, 0x8004d6, 0xc64244, N, N, 0x8f000f, product, N, N]);
        code.extend([0x31aa02, N, 0x8f0004, 0xc2424a, 0x281c18, N]);
        code.extend([SEVEN, [N, N]].concat());
        code.extend(RETURN);
        code.extend([N; 8]);
        let file = write(&format!("sum-{product:x}-{mode:?}"), &raw(&code));
        let (c, h, _) = export(&file, &RAW);
        std::fs::remove_file(file).unwrap();
        assert_eq!(c.contains("entryGuard1"), asks, "{product:x} {mode:?}: {h}\n{c}");
        assert!(!c.contains("resultGuard"), "{product:x} {mode:?}: {h}\n{c}");
    }
}
