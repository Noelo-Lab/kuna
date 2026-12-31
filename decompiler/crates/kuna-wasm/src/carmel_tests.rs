//! Every command on a word-addressed image, a located Carmel program whose CODE
//! word is three bytes and whose DATA word is two: the addresses a document
//! gives are the ones a request takes, and sizes stay bytes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;

use crate::word_tests::{address, rows};
use crate::{run_request, Request};

const TEXT: u64 = 0x100;
const CALLEE: u64 = 0x108;
/// `r0 = 0x20 ; return`, which returns the address of `cell`.
const LOCATE: u64 = 0x10a;
const TABLE: u64 = 0x200;
const TABLE_WORDS: usize = 0x60;

/// CODE:0x100 is a call to 0x108 with a delay slot; its bytes are those of
/// `tests/stages/kuna-carmel-call.xml`.
fn text() -> Vec<u8> {
    [
        [0x42, 0x20, 0x2b, 0x00, 0xec, 0x2b],
        [0x46, 0x00, 0xb1, 0x18, 0x00, 0x2b],
        [0x54, 0x80, 0xb1, 0x00, 0xd8, 0x2b],
        [0x1a, 0x80, 0xb1, 0x00, 0xd8, 0x2b],
        [0x7c, 0x02, 0x31, 0x00, 0xd8, 0x2b],
        [0x40, 0x00, 0xb1, 0x00, 0xd8, 0x2b],
    ]
    .concat()
}

/// The word whose second byte starts the text `world`.
const INSIDE: u64 = TABLE + 0x48;

/// A NUL-terminated text at a word, words that count themselves, and among
/// them a text that starts inside a word.
fn table() -> Vec<u8> {
    let mut bytes = b"hello\0".to_vec();
    bytes.extend((2..TABLE_WORDS).flat_map(|n| [n as u8, 0x80, 0xff]));
    let at = (INSIDE - TABLE) as usize * 3;
    bytes[at..at + 7].copy_from_slice(b"\xffworld\0");
    bytes
}

fn number(value: u64) -> Vec<u8> {
    if value < 0x80 {
        vec![value as u8]
    } else {
        vec![0x82, (value >> 8) as u8, value as u8]
    }
}

/// One section's load records; each is stored as a single number, high byte first.
fn load(section: u8, address: u64, width: usize, bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0xe5, section];
    for (n, chunk) in bytes.chunks(60).enumerate() {
        out.extend([0xe2, 0xd0, section]);
        out.extend(number(address + (n * 60 / width) as u64));
        out.extend([0xed, chunk.len() as u8]);
        out.extend(chunk.iter().rev());
    }
    out
}

fn image(code: &[u8]) -> Vec<u8> {
    let mut out = b"\xe0\x06carmel\x05c.abs\xec\x18\x01\xcc".to_vec();
    let section = |index: u8, kind: &[u8], name: &str, address: u64, words: usize| {
        let mut out = vec![0xe6, index];
        out.extend(kind);
        out.push(name.len() as u8);
        out.extend(name.as_bytes());
        if kind.ends_with(&[0x02]) || kind.ends_with(&[0x08]) {
            out.extend([0xfb, index, 16]); // bits in a DATA or EXT word
        }
        out.extend([0xe2, 0xcc, index]);
        out.extend(number(address));
        out.extend([0xe2, 0xd3, index]);
        out.extend(number(words as u64));
        out
    };
    let public = |index: u8, name: &str, space: u8, address: u64| {
        let mut out = vec![0xe8, index, name.len() as u8];
        out.extend(name.as_bytes());
        out.extend([0xf1, 0xc9, index, 0x00, 0x82, 0x01, space, 0xe2, 0xc9, index]);
        out.extend(number(address));
        out
    };
    let parts: [Vec<u8>; 8] = [
        b"\xea\x26\x17Object format: Absolute".to_vec(),
        Vec::new(),
        [
            section(1, b"\xd2\xc1\xd9\x03", "text", TEXT, code.len() / 3),
            section(2, b"\xd2\xc1\xd9\x03", "table", TABLE, TABLE_WORDS),
            section(3, b"\xd7\xc1\xd9\x02", "data", 0x20, 2),
            section(4, b"\xd7\xc1\xd9\x02", "more", 0x24, 1),
            section(5, b"\xd7\xc1\xd9\x08", "ext", 0x20, 1),
            section(6, b"\xd7\xc1\xd9\x09", "io", 0x20, 1),
        ]
        .concat(),
        [
            public(0x20, "begin", 0x81, TEXT),
            public(0x21, "locate", 0x81, LOCATE),
            public(0x22, "cell", 0x02, 0x20),
            public(0x23, "port", 0x08, 0x20),
        ]
        .concat(),
        Vec::new(),
        [
            load(1, TEXT, 3, code),
            load(2, TABLE, 3, &table()),
            load(3, 0x20, 2, &[0x34, 0x12, 0x78, 0x56]),
            load(4, 0x24, 2, &[0xbc, 0x9a]),
            load(5, 0x20, 2, &[0xe1, 0xe2]),
            load(6, 0x20, 3, &[0x01, 0x02, 0x03]),
        ]
        .concat(),
        [b"\xe2\xc7".to_vec(), number(TEXT)].concat(),
        b"\xe1".to_vec(),
    ];
    let mut offset = out.len() + 8 * parts.len();
    for (n, part) in parts.iter().enumerate() {
        out.extend([0xe2, 0xd7, n as u8, 0x84]);
        out.extend((if part.is_empty() { 0 } else { offset as u32 }).to_be_bytes());
        offset += part.len();
    }
    out.extend(parts.concat());
    out
}

#[test]
fn browser_fixture_calls_locate() {
    let mut code = text();
    code[0] = 0x52; // call 0x10a instead of 0x108
    assert_eq!(image(&code), include_bytes!("../../../../integrations/web/test/fixtures/words.abs").as_slice());
}

struct Image(PathBuf);

impl Image {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!("kuna-wasm-words-{}-{}.abs", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, image(&text())).expect("write the image");
        Image(path)
    }

    fn run(&self, cmd: &str, args: &[&str], asserts: &[&str]) -> Result<Value, String> {
        let specs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../specs");
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let asserts: Vec<String> = asserts.iter().map(|s| s.to_string()).collect();
        run_request(&Request {
            target: None,
            binary: self.0.to_str().unwrap(),
            spec_root: specs.to_str().unwrap(),
            cmd,
            args: &args,
            mode: Some("reliable"),
            language: None,
            asserts: &asserts,
        })
        .map(|json| serde_json::from_str(&json).expect("valid JSON"))
    }

    fn ok(&self, cmd: &str, args: &[&str]) -> Value {
        self.run(cmd, args, &[]).unwrap_or_else(|e| panic!("{cmd} {args:?}: {e}"))
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn a_listed_address_selects_the_same_function_everywhere() {
    let image = Image::new();
    let list = image.ok("list", &[]);
    let functions = rows(&list["functions"]);
    let listed: Vec<u64> = functions.iter().map(|f| address(f, "address")).collect();
    assert!(listed.contains(&TEXT) && listed.contains(&CALLEE), "{listed:x?}");
    let sections: Vec<(u64, u64)> =
        rows(&list["sections"]).iter().map(|s| (address(s, "address"), s["size"].as_u64().unwrap())).collect();
    assert_eq!(sections, [(TEXT, text().len() as u64), (TABLE, table().len() as u64)]);

    for entry in [TEXT, CALLEE] {
        let listed = functions.iter().find(|f| f["address"] == entry).unwrap();
        let selector = listed["address_hex"].as_str().unwrap();
        let at = (entry - TEXT) as usize * 3;
        let doc = image.ok("decompile", &[selector]);
        let [function] = rows(&doc["functions"]) else { panic!("{doc}") };
        assert_eq!((address(function, "address"), &function["name"]), (entry, &listed["name"]));
        assert_eq!(function["error"], Value::Null);
        let doc = image.ok("inspect", &[selector]);
        let function = &doc["function"];
        assert_eq!((address(function, "address"), &function["name"]), (entry, &listed["name"]));
        let instructions = rows(&function["instructions"]);
        assert!(!instructions.is_empty());
        for row in instructions {
            let word = address(row, "address");
            assert_eq!(row["offset"], word - entry);
            let size = row["size"].as_u64().unwrap() as usize;
            let read = image.ok("read", &[row["address_hex"].as_str().unwrap(), &size.to_string()]);
            assert_eq!((address(&read, "address"), &read["bytes"]), (word, &row["bytes"]));
        }
        let read = image.ok("read", &[selector, "3"]);
        assert_eq!(read["bytes"], kuna_console::disasm::hex(&text()[at..at + 3]));
    }
}

#[test]
fn references_name_code_words_at_both_ends() {
    let image = Image::new();
    let callee = image.ok("xrefs", &["0x108"]);
    assert_eq!(address(&callee["function"], "address"), CALLEE);
    let [caller] = rows(&callee["callers"]) else { panic!("{callee}") };
    assert_eq!((address(caller, "address"), &caller["kind"]), (TEXT, &Value::from("call")));
    assert_eq!(caller["name"], "begin");
    let site = address(caller, "from");
    assert!((TEXT..TEXT + 2).contains(&site), "{caller}");

    let begin = image.ok("xrefs", &["begin"]);
    assert_eq!(address(&begin["function"], "address"), TEXT);
    let [call] = rows(&begin["callees"]) else { panic!("{begin}") };
    assert_eq!((address(call, "address"), address(call, "at")), (CALLEE, site));

    let inspected = image.ok("inspect", &["begin"]);
    let instructions = rows(&inspected["function"]["instructions"]);
    let row = instructions.iter().find(|row| row["address"] == site).unwrap_or_else(|| panic!("{instructions:?}"));
    // The callee, and where it returns to past the delay slot.
    assert_eq!(row["targets_hex"], serde_json::json!(["0x108", "0x104"]));
}

#[test]
fn data_and_strings_count_words_and_measure_bytes() {
    let image = Image::new();
    let hex = kuna_console::disasm::hex;
    let exact = image.ok("data", &["0x201", "3"]);
    assert_eq!((address(&exact, "address"), address(&exact, "start")), (TABLE + 1, TABLE + 1));
    assert_eq!((&exact["bytes"], &exact["size"]), (&Value::from("6c6f00"), &Value::from(3)));
    assert_eq!(address(&exact["section"], "address"), TABLE);
    assert_eq!(exact["section"]["size"], table().len());

    // A centred window starts on a whole word, whatever its byte offset.
    for word in TABLE + 0x50..TABLE + 0x56 {
        let doc = image.ok("data", &[&format!("0x{word:x}")]);
        assert_eq!(address(&doc, "address"), word);
        let start = (address(&doc, "start") - TABLE) as usize * 3;
        assert_eq!(doc["bytes"], hex(&table()[start..]), "{word:x}");
        assert_eq!(doc["targets"], serde_json::json!([]));
    }

    let strings = image.ok("strings", &[]);
    let hello = rows(&strings["strings"]).iter().find(|s| s["text"] == "hello").expect("hello");
    assert_eq!((address(hello, "address"), &hello["length"]), (TABLE, &Value::from(5)));
    assert_eq!(hello.get("address_byte_offset"), None);
    let world = rows(&strings["strings"]).iter().find(|s| s["text"] == "world").expect("world");
    assert_eq!((address(world, "address"), &world["address_byte_offset"]), (INSIDE, &Value::from(1)));
    let read = image.ok("read", &[hello["address_hex"].as_str().unwrap(), "6"]);
    assert_eq!(read["bytes"], hex(b"hello\0"));
    let uses = image.ok("uses", &["0x200", "6"]);
    assert_eq!(address(&uses, "address"), TABLE);
}

#[test]
fn a_qualified_place_reads_its_own_memory_and_stops_at_a_gap() {
    let image = Image::new();
    for (place, space, unit, len, bytes) in [
        ("DATA:0x20", "DATA", 2, "2", "3412"),
        ("DATA:0x20", "DATA", 2, "64", "34127856"),
        ("DATA:0x21", "DATA", 2, "64", "7856"),
        ("DATA:0x22", "DATA", 2, "8", ""),
        ("DATA:0x24", "DATA", 2, "8", "bc9a"),
        ("DATA:0xffff", "DATA", 2, "8", ""),
        ("EXT:0x20", "EXT", 2, "8", "e1e2"),
        ("IO:0x20", "IO", 3, "8", "010203"),
        ("CODE:0x201", "CODE", 3, "3", "6c6f00"),
        ("CODE:0x20", "CODE", 3, "8", ""),
    ] {
        let word = u64::from_str_radix(place.split_once("0x").unwrap().1, 16).unwrap();
        for cmd in ["read", "data"] {
            let doc = image.ok(cmd, &[place, len]);
            assert_eq!((address(&doc, "address"), &doc["bytes"]), (word, &Value::from(bytes)), "{cmd} {place}");
            assert_eq!(doc["size"], bytes.len() / 2, "{cmd} {place}");
            assert_eq!((&doc["space"], &doc["unit_bytes"]), (&Value::from(space), &Value::from(unit)));
        }
    }
    let unqualified = image.ok("read", &["0x201", "3"]);
    assert_eq!((unqualified.get("space"), &unqualified["bytes"]), (None, &Value::from("6c6f00")));

    for (place, bytes, item) in [("DATA:0x21", "34127856", "cell"), ("EXT:0x20", "e1e2", "port")] {
        let doc = image.ok("data", &[place]);
        assert_eq!((address(&doc, "start"), &doc["bytes"]), (0x20, &Value::from(bytes)));
        assert_eq!(doc["section"], Value::Null);
        let [row] = rows(&doc["items"]) else { panic!("{doc}") };
        assert_eq!((&row["name"], address(row, "address")), (&Value::from(item), 0x20));
    }

    for cmd in ["read", "data"] {
        for (place, why) in [
            ("DATA:0x10000", "address 0x10000 is outside space DATA"),
            ("DATA:0xffffffffffffffff", "is outside space DATA"),
            ("CODE:0x1000000", "is outside space CODE"),
            ("RAM:0x20", "unknown memory space \"RAM\" (this target has: CODE, DATA, EXT, IO)"),
            ("register:0x0", "unknown memory space"),
        ] {
            let error = image.run(cmd, &[place, "2"], &[]).expect_err(place);
            assert!(error.contains(why), "{cmd} {place}: {error}");
        }
    }
}

#[test]
fn the_target_states_the_bytes_of_an_address_unit() {
    let image = Image::new();
    for doc in [image.ok("list", &[]), image.ok("inspect", &["begin"])] {
        assert_eq!(doc["target"]["code_unit_bytes"], 3);
        let units = serde_json::json!({"CODE": 3, "DATA": 2, "EXT": 2, "IO": 3});
        assert_eq!(doc["target"]["space_unit_bytes"], units);
    }
}

#[test]
fn project_defines_data_at_its_word_address() {
    let image = Image::new();
    let doc = image.run("project", &["words"], &["data [DATA,0x20] int cell"]).unwrap();
    let c = doc["files"]["words.c"].as_str().unwrap();
    assert!(c.contains("int2 cell _at(0x20) = 4660;"), "{c}");
    assert!(doc["files"]["words.h"].as_str().unwrap().contains("typedef int int2;"));
    assert!(c.contains("DATA:0x21 has initial values but no declared object: 0x5678"), "{c}");
}

/// DATA word 0x20 is byte 0x40 of its own space, and not CODE word 0x20.
#[test]
fn a_global_names_its_data_space_and_word() {
    let image = Image::new();
    let doc = image
        .run("inspect", &["0x10a"], &["function 0x10a=locate", "prototype 0x10a short *locate(void)"])
        .expect("inspect locate");
    assert!(rows(&doc["assertions"]).iter().all(|a| a["status"] == "applied"), "{}", doc["assertions"]);
    let function = &doc["function"];
    let globals = rows(&function["globals"]);
    let cell = globals.iter().find(|g| g["name"] == "cell").unwrap_or_else(|| panic!("{function}"));
    assert_eq!((address(cell, "address"), &cell["space"]), (0x20, &Value::from("DATA")));
    let token = rows(&function["tokens"]).iter().find(|t| t["text"] == "cell").expect("cell token");
    assert_eq!(address(token, "global"), 0x20);
    assert_eq!(image.ok("read", &["0x20", "2"])["size"], 0);
}

#[test]
fn an_error_names_the_requested_word() {
    let image = Image::new();
    for cmd in ["decompile", "inspect", "xrefs"] {
        let error = image.run(cmd, &["0x300"], &[]).expect_err("an unmapped word");
        assert!(error.contains("address 0x300 is not mapped"), "{cmd}: {error}");
        let error = image.run(cmd, &["_begin"], &[]).expect_err("a misspelled name");
        assert!(error.contains("\"begin\" (0x100)"), "{cmd}: {error}");
    }
    for (cmd, args) in [
        ("decompile", &["0xffffffffffffffff"][..]),
        ("read", &["0xffffffffffffffff", "1"]),
        ("data", &["0xffffffffffffffff"]),
        ("uses", &["0xffffffffffffffff", "1"]),
    ] {
        let error = image.run(cmd, args, &[]).expect_err("no such byte offset");
        assert!(error.contains("0xffffffffffffffff overflows"), "{cmd}: {error}");
    }
}
