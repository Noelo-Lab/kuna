use crate::common;
use serde_json::Value;

// IEEE-695: a0l = 42 ; return at CODE:0x40, a different value at DATA:0x40.
// `both` is CODE:0x41 and DATA:0x41; `twin` is CODE:0x40 and CODE:0x41.
fn image() -> Vec<u8> {
    labelled(b"answer", b"both")
}

fn labelled(first: &[u8], second: &[u8]) -> Vec<u8> {
    let parts: [&[u8]; 8] = [
        b"\xf0\x20\x00\xf1\xce\x20\x00\x26\x01",
        b"",
        &[
            &b"\xe6\x01\xc1\xd3\x04text\x03\xe2\xcc\x01\x40\xe2\xd3\x01\x04"[..],
            b"\xe6\x02\xc1\xd3\x04data\x02\xe2\xcc\x02\x40\xe2\xd3\x02\x04",
        ].concat(),
        &[
            &[&[0xe8, 0x20, first.len() as u8][..], first, b"\xf1\xc9\x20\x00\x08\x82\x01\x81\xe2\xc9\x20\x40"].concat()[..],
            b"\xe8\x21\x05value\xf1\xc9\x21\x00\x08\x82\x01\x02\xe2\xc9\x21\x40",
            &[&[0xe8, 0x22, second.len() as u8][..], second, b"\xf1\xc9\x22\x00\x08\x82\x01\x81\xe2\xc9\x22\x41"].concat()[..],
            b"\xe8\x23\x04both\xf1\xc9\x23\x00\x08\x82\x01\x02\xe2\xc9\x23\x41",
            b"\xe8\x24\x04twin\xf1\xc9\x24\x00\x08\x82\x01\x81\xe2\xc9\x24\x40",
            b"\xe8\x25\x04twin\xf1\xc9\x25\x00\x08\x82\x01\x81\xe2\xc9\x25\x41",
        ].concat(),
        b"",
        &[
            &b"\xe5\x01\xe2\xd0\x01\x40\xed\x06\xb1\x80\x54\x2b\xd8\x00"[..],
            b"\xe5\x02\xe2\xd0\x02\x40\xed\x04\x12\x34\x56\x78",
        ].concat(),
        b"\xe2\xc7\xbe\x40\xbf",
        b"\xe1",
    ];
    module(parts)
}

pub(crate) fn module(parts: [&[u8]; 8]) -> Vec<u8> {
    let mut out = b"\xe0\x06carmel\x05a.abs\xec\x18\x01\xcc".to_vec();
    let mut offset = out.len() + 8 * parts.len();
    for (n, part) in parts.iter().enumerate() {
        out.extend([0xe2, 0xd7, n as u8, 0x84]);
        let start = if part.is_empty() { 0 } else { offset as u32 };
        out.extend(start.to_be_bytes());
        offset += part.len();
    }
    out.extend(parts.concat());
    out
}

#[test]
fn word_addresses_through_both_load_paths() {
    let file = common::scratch_file("located-word", "bin");
    std::fs::write(&file, image()).unwrap();
    let path = file.to_str().unwrap();
    let run = |command, selector, options: &[&str]| {
        let mut argv = vec![command, path, selector];
        argv.extend_from_slice(options);
        let (out, err, code) = common::run_kuna(&argv);
        assert_eq!(code, 0, "{argv:?}\n{err}\n{out}");
        out
    };
    for command in ["disassemble", "raw-pcode"] {
        for target in ["answer", "0x40", "40", "0x40-0x42", "CODE:0x40", "CODE:0x40-0x42"] {
            let doc: Value = serde_json::from_str(&run(command, target, &["--json"])).unwrap();
            assert_eq!(doc["instructions"][0]["address"], 0x40);
            assert_eq!(doc["instructions"][1]["address"], 0x41);
            assert_eq!(doc["instructions"][1]["mnemonic"], "return");
        }
    }
    for target in ["answer", "0x40"] {
        let c = run("decompile", target, &[]);
        assert!(c.contains("return 0x2a;"), "{c}");
    }
    let c = run("decompile-all", "--addr", &["0x40"]);
    assert!(c.contains("return 0x2a;"), "{c}");
    for target in ["value", "DATA:0x40", "DATA:0x40-0x43"] {
        let data: Value = serde_json::from_str(&run("read", target, &["--json"])).unwrap();
        assert_eq!(data["space"], "DATA");
        assert_eq!(data["start"], 0x40);
        assert_eq!(data["end"], 0x42);
        assert_eq!(data["hex"], "34127856");
    }
    let data: Value = serde_json::from_str(&run("read", "DATA:0x40-0x41", &["--json"])).unwrap();
    assert_eq!(data["hex"], "3412");
    for target in ["0x40", "CODE:0x40"] {
        let code: Value = serde_json::from_str(&run("read", target, &["--json"])).unwrap();
        assert_eq!(code["hex"], "5480b100d82b");
    }
    for (cmd, spec, why) in [
        ("read", "DATA:0x42", "no bytes mapped"),
        ("raw-pcode", "value", "not executable"),
        ("read", "0x42", "no bytes mapped"),
    ] {
        let (out, err, status) = common::run_kuna(&[cmd, path, spec]);
        assert!(status != 0 && err.contains(why), "{cmd} {spec}: {err}\n{out}");
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_name_in_code_and_data_is_never_silently_data() {
    let file = common::scratch_file("located-both", "bin");
    std::fs::write(&file, image()).unwrap();
    let path = file.to_str().unwrap();
    for (command, name, places) in [
        ("disassemble", "both", "CODE:0x41 or DATA:0x41"),
        ("read", "both", "CODE:0x41 or DATA:0x41"),
        ("raw-pcode", "twin", "CODE:0x40 or CODE:0x41"),
    ] {
        let (out, err, code) = common::run_kuna(&[command, path, name]);
        assert_eq!(code, 1, "{command}: {err}\n{out}");
        assert!(err.contains(&format!("ambiguous name {name:?}; specify {places}")), "{command}: {err}");
    }
    for argv in [
        &["raw-pcode", path, "both", "--count", "1", "--json"][..],
        &["disassemble", path, "both", "--as", "code", "--count", "1", "--json"],
        &["disassemble", path, "CODE:0x41", "--count", "1", "--json"],
    ] {
        let (out, err, code) = common::run_kuna(argv);
        assert_eq!(code, 0, "{argv:?}: {err}\n{out}");
        let doc: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(doc["instructions"][0]["address"], 0x41, "{argv:?}");
        assert_eq!(doc["instructions"][0]["mnemonic"], "return", "{argv:?}");
    }
    for (target, hex) in [("DATA:0x41", "7856"), ("CODE:0x41", "00d82b")] {
        let (out, err, code) = common::run_kuna(&["read", path, target, "--json"]);
        assert_eq!(code, 0, "{target}: {err}\n{out}");
        let doc: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(doc["hex"], hex, "{target}");
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn public_labels_survive_duplicate_names_and_discovery() {
    let file = common::scratch_file("located-shared", "bin");
    let path = file.to_str().unwrap();
    for (first, second, definition) in [
        (&b"twin"[..], &b"twin"[..], "0x41"),
        (b"answer", b"twin", "0x41"),
        (b"twin", b"both", "0x41=twin"),
    ] {
        std::fs::write(&file, labelled(first, second)).unwrap();
        let (out, err, code) = common::run_kuna(&["functions", path, "--define-function", definition]);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("0x40") && out.contains("0x41"), "{out}");
        let (_, err, code) = common::run_kuna(&["disassemble", path, "twin"]);
        assert_eq!(code, 1, "{err}");
        assert!(err.contains("CODE:0x40 or CODE:0x41"), "{err}");
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_short_data_read_says_where_the_image_ends() {
    let file = common::scratch_file("located-short", "bin");
    std::fs::write(&file, image()).unwrap();
    let path = file.to_str().unwrap();
    for (target, options, short) in [
        ("DATA:0x40-0x43", &[][..], true),
        ("DATA:0x40", &["--bytes", "5"], true),
        ("DATA:0x40", &["--count", "2"], true),
        ("value", &[], true),
        ("DATA:0x40-0x42", &[], false),
        ("DATA:0x40", &["--bytes", "4"], false),
        ("DATA:0x40", &["--count", "1"], false),
    ] {
        let mut argv = vec!["read", path, target, "--json"];
        argv.extend_from_slice(options);
        let (out, err, code) = common::run_kuna(&argv);
        assert_eq!(code, 0, "{argv:?}: {err}\n{out}");
        let doc: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(doc["hex"], "34127856", "{argv:?}");
        let note = "the listing stops at DATA:0x42, where the mapped memory holding DATA:0x40 ends";
        let noted = doc["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains(note));
        assert_eq!((noted, err.contains(note)), (short, short), "{argv:?}: {err}");
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn lookup_errors_name_word_addresses() {
    let file = common::scratch_file("located-errors", "bin");
    std::fs::write(&file, image()).unwrap();
    let path = file.to_str().unwrap();
    for (argv, expected) in [
        (&["decompile-all", path, "--addr", "0x42"][..], &["address 0x42 is not mapped"][..]),
        (&["decompile", path, "0x42", "--json"], &["address 0x42 is not mapped"]),
        (&["decompile", path, "0x42"], &["address 0x42 is not mapped"]),
        (&["decompile", path, "_answer"], &["did you mean \"answer\" (0x40)?"]),
        (&["decompile", path, "twin"], &["--addr 0x40, --addr 0x41"]),
        (&["decompile", path, "_answer", "--json"], &["did you mean \"answer\" (0x40)?"]),
        (
            &["decompile-all", path, "--functions", "twin"],
            &["answer at 0x40\n", "both at 0x41\n", "--addr 0x40, --addr 0x41"],
        ),
    ] {
        let (out, err, code) = common::run_kuna(argv);
        assert_eq!(code, 1, "{argv:?}: {err}\n{out}");
        for text in expected {
            assert!(err.contains(text), "{argv:?}: {err}\n{out}");
        }
    }
    std::fs::remove_file(file).unwrap();
}

// a0l = 42; cliw 0 with only ALU1 doing a0l += a0l; return.
fn with_definition(missing: bool) -> Vec<u8> {
    let mut contents = Vec::from(&b"\xe5\x01\xe2\xd0\x01\x40\xed\x12\xb1\x80\x54\x2b\xec\x00\x8c\x60\x00\xdc\x60\xc0\x2b\xd8\x00\x2b\xec\x00"[..]);
    // Highest bits first. Omit a zero word to distinguish a hole from data.
    contents.extend(b"\xe5\x02\xe2\xd0\x02\x83\xe8\x00\x00\xed\x03\x7f\xff\xff");
    if !missing {
        contents.extend(b"\xed\x03\x00\x00\x00");
    }
    contents.extend(b"\xe2\xd0\x02\x83\xe8\x00\x02\xed\x06\x3f\xff\xff\x7f\xff\xf8");
    module([
        b"\xf0\x20\x00\xf1\xce\x20\x00\x26\x01",
        b"",
        &[
            &b"\xe6\x01\xc1\xd3\x04text\x03\xe2\xcc\x01\x40\xe2\xd3\x01\x06"[..],
            b"\xe6\x02\xc1\xd3\x04defs\x03\xe2\xcc\x02\x83\xe8\x00\x00\xe2\xd3\x02\x04",
        ].concat(),
        b"", b"", &contents, b"\xe2\xc7\xbe\x40\xbf", b"\xe1",
    ])
}

#[test]
fn a_reference_uses_physical_code_not_the_order_in_the_module() {
    let file = common::scratch_file("located-packet", "abs");
    let path = file.to_str().unwrap();
    let query = |command, target, expected| {
        let (out, err, status) = common::run_kuna(&[command, path, target, "--json"]);
        assert_eq!(status, expected, "{command} {target}: {err}\n{out}");
        serde_json::from_str::<Value>(&out).unwrap()
    };
    std::fs::write(&file, with_definition(false)).unwrap();
    let code = query("read", "CODE:0xe80000-0xe80004", 0);
    assert_eq!(code["hex"], "f8ff7fffff3f000000ffff7f");
    let listing = query("disassemble", "0x42-0x44", 0);
    let row = &listing["instructions"][0];
    assert_eq!(row["mnemonic"], "cliw");
    assert!(row["operands"].as_str().unwrap().contains("a0l = a0l + a0l"), "{row}");
    let (c, err, status) = common::run_kuna(&["decompile", path, "0x40"]);
    assert_eq!(status, 0, "{err}");
    assert!(c.contains("return 0x54;"), "{c}");

    std::fs::write(&file, with_definition(true)).unwrap();
    assert_eq!(query("read", "CODE:0xe80000", 0)["hex"], "f8ff7fffff3f");
    assert_eq!(query("read", "CODE:0xe80003", 0)["hex"], "ffff7f");
    let unresolved = query("raw-pcode", "0x42-0x44", 1);
    assert!(unresolved["instructions"].as_array().unwrap().is_empty());
    std::fs::remove_file(file).unwrap();
}

fn placed_definitions(address: u32, size: u8, words: &[u8]) -> Vec<u8> {
    let mut sections = b"\xe6\x01\xd2\xc1\xd9\x03\x01c\xe2\xcc\x01\x20\xe2\xd3\x01\x02\xe6\x02\xd2\xc1\xd9\x03\x01w\xe2\xcc\x02\x83".to_vec();
    sections.extend(&address.to_be_bytes()[1..]);
    sections.extend([0xe2, 0xd3, 2, size]);
    let mut contents = b"\xe5\x01\xe2\xd0\x01\x20\xed\x06\x2b\xec\x00\x2b\xd8\x00\xe5\x02\xe2\xd0\x02\x83".to_vec();
    contents.extend(&address.to_be_bytes()[1..]);
    contents.extend(words);
    module([
        b"\xea\x26\x17Object format: Absolute", b"", &sections, b"", b"", &contents, b"\xe2\xc7\x20", b"\xe1",
    ])
}

#[test]
fn a_tiof_definition_respects_both_constant_and_window_boundaries() {
    let file = common::scratch_file("located-window", "abs");
    let path = file.to_str().unwrap();
    let words = |where_: &str| {
        let (out, err, status) = common::run_kuna(&["read", path, where_, "--json"]);
        assert_eq!(status, 0, "{where_}: {err}");
        serde_json::from_str::<Value>(&out).unwrap()["hex"].as_str().unwrap().to_owned()
    };
    // One number, two numbers and four numbers represent the same logical
    // words as the IEEE-695 module. Each TIOF number starts at its high end.
    for (at, constants) in [
        (0xe80000, &b"\xed\x0c\x7f\xff\xf8\x3f\xff\xff\x00\x00\x00\x7f\xff\xff"[..]),
        (0xe80400, &b"\xe4\x06\x00\x00\x00\x7f\xff\xff\x06\x7f\xff\xf8\x3f\xff\xff"[..]),
        (0xe8fc00, &b"\xe4\x03\x7f\xff\xff\x03\x00\x00\x00\x03\x3f\xff\xff\x03\x7f\xff\xf8"[..]),
    ] {
        std::fs::write(&file, placed_definitions(at, 4, constants)).unwrap();
        assert_eq!(words("CODE:0xe80000-0xe80004"), "f8ff7fffff3f000000ffff7f");
    }
    // A partial group at both ends and one full group in the middle.
    let data = b"\xe4\x03\x01\x00\x03\x03\x01\x00\x04\x03\x01\x00\x05\x03\x01\x00\x06\x03\x01\x00\x07\x03\x01\x00\x08";
    std::fs::write(&file, placed_definitions(0xe80003, 6, data)).unwrap();
    assert_eq!(words("CODE:0xe80000"), "030001");
    assert_eq!(words("CODE:0xe80004-0xe80008"), "070001060001050001040001");
    assert_eq!(words("CODE:0xe8000b"), "080001");
    std::fs::write(&file, placed_definitions(0xe803ff, 6, data)).unwrap();
    assert_eq!(words("CODE:0xe803fc"), "030001");
    assert_eq!(words("CODE:0xe80000-0xe80004"), "070001060001050001040001");
    std::fs::write(&file, placed_definitions(0xe7fffe, 6, data)).unwrap();
    assert_eq!(words("CODE:0xe7fffe-0xe80000"), "030001040001");
    assert_eq!(words("CODE:0xe80000-0xe80004"), "080001070001060001050001");
    std::fs::write(&file, placed_definitions(0xe8ffff, 6, data)).unwrap();
    assert_eq!(words("CODE:0xe803fc"), "030001");
    assert_eq!(words("CODE:0xe90000-0xe90002"), "040001050001");
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_located_image_cannot_define_the_same_physical_word_twice() {
    let file = common::scratch_file("aliased-definitions", "abs");
    let path = file.to_str().unwrap();
    let image = module([
        b"\xf0\x20\x00\xf1\xce\x20\x00\x26\x01", b"",
        b"\xe6\x01\xc1\xd3\x01w\x03\xe2\xcc\x01\x83\xe8\x00\x00\xe2\xd3\x01\x82\x04\x01",
        b"", b"",
        b"\xe5\x01\xe2\xd0\x01\x83\xe8\x00\x00\xed\x03\x12\x34\x56\xe2\xd0\x01\x83\xe8\x04\x00\xed\x03\x65\x43\x21",
        b"", b"\xe1",
    ]);
    std::fs::write(&file, image).unwrap();
    let (_, err, status) = common::run_kuna(&["read", path, "CODE:0xe80003"]);
    assert!(status != 0 && err.contains("overlap"), "{err}");
    std::fs::remove_file(file).unwrap();
}
