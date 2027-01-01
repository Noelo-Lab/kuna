//! The documents of a word-addressed program: AVR, whose `code` word is two
//! bytes and whose `mem` counts bytes. The front-end has no raw loading and an
//! AVR ELF uses byte addresses, so the program comes from the library's memory
//! map and each request goes through [`crate::answer`], as a loaded file's does.

use kuna_console::assertions::{apply_image_scoped, apply_program_scoped};
use kuna_console::engine::{Bootstrap, ConsoleProgram, LoadEntry, LoadMap, LoadRegion};
use serde_json::{json, Value};

const SPECS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../specs");
const MAIN: u64 = 0x100;
const HELPER: u64 = 0x106;
const TEXT: u64 = 0x200;

/// `CALL 0x106 ; LDS r24,0x200 ; RET ; NOP`, then
/// `LDS r24,0x202 ; STS 0x203,r24 ; RET`.
const FLASH: [u8; 22] = [
    0x0e, 0x94, 0x06, 0x01, 0x80, 0x91, 0x00, 0x02, 0x08, 0x95, 0x00, 0x00, //
    0x80, 0x91, 0x02, 0x02, 0x80, 0x93, 0x03, 0x02, 0x08, 0x95,
];
/// One text at a word and one at the second byte of word 0x203.
const TEXTS: &[u8; 14] = b"hello\0\xffworld\0\xff";

/// `mem` holds bytes at the same numbers as the flash's words and as its byte
/// offsets, with a gap at 0x202.
fn program(asserts: &[&str]) -> ConsoleProgram {
    let map = LoadMap::new()
        .region(LoadRegion::bytes(MAIN, FLASH).executable(true))
        .region(LoadRegion::bytes(TEXT, *TEXTS))
        .entry(LoadEntry::new(MAIN).named("main"))
        .data_region("mem", LoadRegion::zero_filled(0, 32))
        .data_region("mem", LoadRegion::bytes(0x200, [0x2a, 0x2b]))
        .data_region("mem", LoadRegion::bytes(0x203, [0x2c]));
    let mut prog = Bootstrap::new(&[SPECS])
        .target("avr8:LE:16:atmega256")
        .memory_map("avr", &map)
        .expect("bootstrap the memory map");
    prog.arch_mut().set_kuna_option("listing", "on").expect("option listing");
    let asserts: Vec<String> = asserts.iter().map(|s| s.to_string()).collect();
    prog.set_assertions(crate::parse_asserts(&asserts).expect("directives"));
    apply_image_scoped(&mut prog);
    prog.commit_pending_analysis().expect("analysis commit");
    apply_program_scoped(&mut prog);
    prog
}

fn run(cmd: &str, args: &[&str], asserts: &[&str]) -> Result<Value, String> {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    crate::run_program("avr", program(asserts), cmd, &args).map(|json| serde_json::from_str(&json).expect("valid JSON"))
}

fn ok(cmd: &str, args: &[&str]) -> Value {
    run(cmd, args, &[]).unwrap_or_else(|e| panic!("{cmd} {args:?}: {e}"))
}

pub fn rows(value: &Value) -> &[Value] {
    value.as_array().unwrap_or_else(|| panic!("no array: {value}"))
}

/// The address `key` of `row`, whose `_hex` twin must agree.
pub fn address(row: &Value, key: &str) -> u64 {
    let value = row[key].as_u64().unwrap_or_else(|| panic!("no {key}: {row}"));
    assert_eq!(row[format!("{key}_hex")], format!("0x{value:x}"), "{row}");
    value
}

#[test]
fn a_listed_word_selects_the_same_function_everywhere() {
    let list = ok("list", &[]);
    assert_eq!(list["target"]["code_unit_bytes"], 2);
    assert_eq!((&list["target"]["code_space"], &list["target"]["data_space"]), (&json!("code"), &json!("mem")));
    let units = &list["target"]["space_unit_bytes"];
    assert_eq!((&units["code"], &units["mem"]), (&json!(2), &json!(1)));
    assert_eq!(units.get("register"), None);
    let sections: Vec<_> = rows(&list["sections"]).iter().map(|s| (address(s, "address"), s["size"].clone())).collect();
    assert_eq!(sections, [(MAIN, json!(FLASH.len())), (TEXT, json!(TEXTS.len()))]);

    for entry in [MAIN, HELPER] {
        let listed = rows(&list["functions"]).iter().find(|f| f["address"] == entry).expect("listed");
        let selector = listed["address_hex"].as_str().unwrap();
        let doc = ok("decompile", &[selector]);
        let [function] = rows(&doc["functions"]) else { panic!("{doc}") };
        assert_eq!((address(function, "address"), &function["error"]), (entry, &Value::Null));
        let doc = ok("inspect", &[selector]);
        assert_eq!(doc["target"], list["target"]);
        assert_eq!(address(&doc["function"], "address"), entry);
        let instructions = rows(&doc["function"]["instructions"]);
        assert!(!instructions.is_empty());
        for row in instructions {
            let word = address(row, "address");
            assert_eq!(row["offset"], word - entry);
            let read = ok("read", &[row["address_hex"].as_str().unwrap(), &row["size"].to_string()]);
            assert_eq!((address(&read, "address"), &read["bytes"]), (word, &row["bytes"]));
        }
    }
}

#[test]
fn references_and_errors_count_words() {
    let helper = ok("xrefs", &["0x106"]);
    let [caller] = rows(&helper["callers"]) else { panic!("{helper}") };
    assert_eq!((address(caller, "address"), address(caller, "from")), (MAIN, MAIN));
    let main = ok("xrefs", &["main"]);
    let [callee] = rows(&main["callees"]) else { panic!("{main}") };
    assert_eq!((address(callee, "address"), address(callee, "at")), (HELPER, MAIN));
    // LDS reads mem:0x200, whatever the flash holds at that byte offset.
    let [load] = rows(&main["data_refs"]) else { panic!("{main}") };
    assert_eq!((&load["space"], address(load, "address"), address(load, "at")), (&json!("mem"), 0x200, MAIN + 2));
    assert_eq!(load["kind"], "read");
    assert!(rows(&main["callers"]).is_empty(), "{main}");
    // An operand names its memory even where the image holds no byte of it.
    let [absent, store] = rows(&helper["data_refs"]) else { panic!("{helper}") };
    assert_eq!((&absent["space"], address(absent, "address"), &absent["kind"]), (&json!("mem"), 0x202, &json!("read")));
    assert_eq!((&store["space"], address(store, "address"), &store["kind"]), (&json!("mem"), 0x203, &json!("write")));

    let error = run("decompile", &["0x300"], &[]).expect_err("an unmapped word");
    assert!(error.contains("address 0x300 is not mapped"), "{error}");
}

#[test]
fn uses_are_of_the_memory_the_range_names() {
    let doc = ok("uses", &["mem:0x200", "4"]);
    assert_eq!((&doc["space"], &doc["unit_bytes"], address(&doc, "address")), (&json!("mem"), &json!(1), 0x200));
    let [load, absent, store] = rows(&doc["uses"]) else { panic!("{doc}") };
    assert_eq!((address(absent, "to"), address(absent, "at"), &absent["kind"]), (0x202, HELPER, &json!("read")));
    assert_eq!((address(load, "to"), address(load, "at"), &load["kind"]), (0x200, MAIN + 2, &json!("read")));
    assert_eq!((address(load, "address"), &load["name"], &load["via"]), (MAIN, &json!("main"), &Value::Null));
    assert_eq!((address(store, "to"), address(store, "at"), &store["kind"]), (0x203, HELPER + 2, &json!("write")));
    assert_eq!(address(store, "address"), HELPER);
    // Code word 0x100 is byte 0x200 and code word 0x200 has the load's number:
    // neither is the byte it reads. Nor are the bytes beside it.
    for (place, len) in [("0x200", "4"), ("code:0x200", "4"), ("0x100", "2"), ("code:0x100", "2"), ("mem:0x201", "1")] {
        let doc = ok("uses", &[place, len]);
        assert_eq!(doc["uses"], json!([]), "{place}: {doc}");
    }
    // The LDS destination and STS source are both r24, not accesses to SRAM.
    assert_eq!(ok("uses", &["mem:0x0", "32"])["uses"], json!([]));
    assert!(run("uses", &["mem:0x10000", "1"], &[]).is_err());
}

#[test]
fn a_window_outside_the_code_space_says_what_is_mapped_beside_it() {
    for (args, before, after) in [
        (&["mem:0x200"][..], false, false),
        (&["mem:0x200", "1"], false, true),
        (&["mem:0x201", "1"], true, false),
        (&["mem:0x202", "1"], true, false),
        (&["mem:0x203", "4"], false, false),
    ] {
        let doc = ok("data", args);
        assert_eq!((&doc["more_before"], &doc["more_after"]), (&json!(before), &json!(after)), "{args:?}: {doc}");
    }
    let code = ok("data", &["code:0x200", "2"]);
    assert_eq!((code.get("more_before"), code.get("more_after")), (None, None));
}

/// The code is at bytes 0x200 to 0x216 and 0x400 on, `mem` at 0x201 and 0x203.
#[test]
fn a_window_in_a_gap_stops_at_the_bytes_around_it() {
    for (place, start, span) in [("0x180", 0x140, 0x180), ("0x10c", 0x10b, 0x1ea), ("mem:0x202", 0x202, 1)] {
        let doc = ok("data", &[place]);
        assert_eq!((address(&doc, "start"), &doc["span"], &doc["bytes"]), (start, &json!(span), &json!("")), "{place}: {doc}");
    }
}

#[test]
fn a_byte_addressed_code_space_can_have_word_addressed_data() {
    let map = LoadMap::new()
        // csrr a0,0x300; ret
        .region(LoadRegion::bytes(0x100, [0x73, 0x25, 0, 0x30, 0x67, 0x80, 0, 0]).executable(true))
        .entry(LoadEntry::new(0x100))
        .data_region("csreg", LoadRegion::bytes(0x300, [1, 2, 3, 4, 5, 6, 7, 8]));
    let request = |cmd, args: &[&str]| -> Value {
        let mut p = Bootstrap::new(&[SPECS]).target("RISCV:LE:64:default").memory_map("rv", &map).unwrap();
        p.commit_pending_analysis().unwrap();
        let args: Vec<_> = args.iter().map(|s| s.to_string()).collect();
        serde_json::from_str(&crate::run_program("rv", p, cmd, &args).unwrap()).unwrap()
    };
    let list = request("list", &[]);
    assert_eq!(list["target"]["code_unit_bytes"], 1);
    assert_eq!(list["target"]["space_unit_bytes"]["csreg"], 8);
    let uses = request("uses", &["csreg:0x300", "8"]);
    let [site] = rows(&uses["uses"]) else { panic!("{uses}") };
    assert_eq!((address(site, "at"), address(site, "to")), (0x100, 0x300));
    let xrefs = request("xrefs", &["0x100"]);
    let [load] = rows(&xrefs["data_refs"]) else { panic!("{xrefs}") };
    assert_eq!((&load["space"], address(load, "address")), (&json!("csreg"), 0x300));
    for cmd in ["read", "data"] {
        let doc = request(cmd, &["csreg:0x300", "8"]);
        assert_eq!(doc["unit_bytes"], 8);
        assert_eq!(doc["bytes"], "0102030405060708", "{doc}");
    }
}

#[test]
fn mapped_bytes_reject_overlays_without_changing_either_space() {
    let doc = run("read", &["0x200", "2"], &["bytes 0x200 4142"]).expect("read");
    assert_eq!(doc["assertions"][0]["status"], "rejected");
    assert_eq!(doc["bytes"], "6865");
    assert_eq!(run("read", &["mem:0x200", "2"], &["bytes 0x200 4142"]).expect("read")["bytes"], "2a2b");
}

#[test]
fn a_string_inside_a_word_gives_its_distance_into_it() {
    let strings = ok("strings", &[]);
    let found = |text: &str| rows(&strings["strings"]).iter().find(|s| s["text"] == text).expect("the text");
    let (hello, world) = (found("hello"), found("world"));
    assert_eq!((address(hello, "address"), hello.get("address_byte_offset")), (TEXT, None));
    assert_eq!((address(world, "address"), &world["address_byte_offset"]), (TEXT + 3, &json!(1)));
    let data = ok("data", &["0x203"]);
    assert_eq!((address(&data, "start"), &data["size"]), (TEXT, &json!(TEXTS.len())));
    assert_eq!(data["targets"], json!([]));
}

#[test]
fn code_and_data_with_one_number_are_two_places() {
    for (place, space, unit, bytes) in [
        ("0x200", None, None, "68656c6c"),
        ("code:0x200", Some("code"), Some(2), "68656c6c"),
        ("mem:0x200", Some("mem"), Some(1), "2a2b"),
        ("mem:0x201", Some("mem"), Some(1), "2b"),
        ("mem:0x202", Some("mem"), Some(1), ""),
        ("mem:0x203", Some("mem"), Some(1), "2c"),
    ] {
        for cmd in ["read", "data"] {
            let doc = ok(cmd, &[place, "4"]);
            assert_eq!((&doc["bytes"], &doc["size"]), (&json!(bytes), &json!(bytes.len() / 2)), "{cmd} {place}");
            assert_eq!((doc["space"].as_str(), doc["unit_bytes"].as_u64()), (space, unit), "{cmd} {place}");
        }
    }
    let error = run("read", &["mem:0x10000", "1"], &[]).expect_err("past mem");
    assert!(error.contains("address 0x10000 is outside space mem"), "{error}");

    let doc = run("inspect", &["main"], &["data [mem,0x200] unsigned char counter"]).expect("inspect main");
    assert_eq!(doc["assertions"][0]["status"], "applied");
    let globals = rows(&doc["function"]["globals"]);
    let counter = globals.iter().find(|g| g["name"] == "counter").unwrap_or_else(|| panic!("{}", doc["function"]));
    assert_eq!((address(counter, "address"), &counter["space"]), (0x200, &json!("mem")));
    let data = run("data", &["mem:0x201"], &["data [mem,0x200] unsigned char counter"]).expect("data");
    assert_eq!((address(&data["items"][0], "address"), &data["items"][0]["name"]), (0x200, &json!("counter")));
}
