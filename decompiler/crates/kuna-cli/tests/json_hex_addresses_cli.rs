//! Every numeric address in a JSON document has its `0x` string beside it, that
//! string is what a command reads back, and a decimal number passed back instead
//! is explained where the image maps only the decimal reading (issue #2409).

use serde_json::Value;

use crate::common::{fixture, repo_root, run_kuna, scratch_file};

fn kuna(args: &[&str]) -> (String, String, i32) {
    let specs = repo_root().join("specs");
    let mut argv = args.to_vec();
    // `targets` reads no processor spec and takes no path to one.
    if args[0] != "targets" {
        argv.extend_from_slice(&["--sleighpath", specs.to_str().unwrap()]);
    }
    run_kuna(&argv)
}

fn json(args: &[&str]) -> Value {
    let (stdout, stderr, code) = kuna(args);
    assert_eq!(code, 0, "kuna {args:?}:\n{stderr}");
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("kuna {args:?} printed no JSON ({e}):\n{stdout}"))
}

/// The number fields of the documents below that are no address: sizes, counts,
/// lines, ordinals, frame offsets and settings.
const NOT_ADDRESSES: &[&str] = &[
    "addend", "arg_index", "backtraces", "byte_length", "bytes", "calleeOrder", "cases", "code_bytes", "count",
    "data_refs_count", "decompiled_bytes", "decompiled_functions", "edgeCount", "executable_bytes", "file_size", "flash_bytes",
    "functionCount", "functions", "index", "instruction_count", "instructions", "jumptablemax", "length",
    "lifted_bytes", "line", "line_number", "max_size", "maxinstruction", "min_length", "min_size", "no_callers",
    "offset", "ordinal", "reachable_from_entry", "read", "schemaVersion", "size", "slot", "stack_offset", "total",
    "unlifted_functions", "unlifted_nul_bytes", "unread_tables_count", "unstructured_gotos", "variable",
    "xrefs_count",
];

/// The arrays of numbers: lines, and the two documented as decimal only.
const NUMBER_ARRAYS: &[&str] = &["addresses", "line_numbers"];

/// Every number of `value` that is neither listed above nor beside its own hex
/// string, by path; `paired` counts the ones that are.
fn unpaired(value: &Value, path: &str, paired: &mut usize, out: &mut Vec<String>) {
    match value {
        Value::Array(items) => {
            let name = path.rsplit('.').next().unwrap();
            for item in items {
                if item.is_number() && !NUMBER_ARRAYS.contains(&name) {
                    out.push(format!("{path}[]"));
                }
                unpaired(item, path, paired, out);
            }
        }
        Value::Object(fields) => {
            for (name, field) in fields {
                let path = format!("{path}.{name}");
                let hex = [format!("{name}_hex"), format!("{name}Hex")].iter().find_map(|key| fields.get(key));
                match (field.as_u64(), hex) {
                    (Some(number), Some(hex)) => {
                        assert_eq!(hex, &Value::from(format!("{number:#x}")), "{path}");
                        *paired += 1;
                    }
                    (None, Some(hex)) => assert!(field.is_null() && hex.is_null(), "{path}: {field} / {hex}"),
                    _ if (field.is_i64() || field.is_u64()) && !NOT_ADDRESSES.contains(&name.as_str()) => out.push(path.clone()),
                    _ => {}
                }
                unpaired(field, &path, paired, out);
            }
        }
        _ => {}
    }
}

/// The check over every command that prints addresses as JSON. A new number
/// field fails it until it has its string or is listed as no address.
#[test]
fn every_numeric_address_has_its_hex_string() {
    let fauxware = fixture("fauxware");
    let switch = fixture("pe_switchdelta_x86_64.exe");
    let relocated = fixture("i386_pie_nl");
    let crypto = fixture("cryptoconst_x86_64");
    let flash = repo_root().join("integrations/web/test/fixtures/flash.hex").to_str().unwrap().to_string();
    let runs: &[&[&str]] = &[
        &["functions", &fauxware, "--json"],
        &["functions", &fauxware, "--summary", "--json", "--option", "maxinstruction", "5"],
        &["functions", &switch, "--summary", "--json", "--option", "jumptablemax", "2"],
        &["decompile-all", &fauxware, "--json", "--tokens", "--coverage", "--option", "stackviews", "on"],
        &["decompile", &fauxware, "--addr", "0x400725", "--json"],
        &["decompile-graph", &fauxware],
        &["xrefs", &fauxware, "--to", "puts", "--json"],
        &["xrefs", &fauxware, "--from", "main", "--json"],
        &["disassemble", &fauxware, "main", "--json"],
        &["read", &relocated, "0x9ff0", "--bytes", "64", "--json"],
        &["raw-pcode", &fauxware, "main", "--json"],
        &["raw-pcode", &fauxware, "main", "--follow", "--json"],
        &["strings", &fauxware, "--json"],
        &["crypto", &crypto, "--json"],
        &["targets", &flash, "--json"],
        &["decompile-graph", &flash, "--target", "avr8:LE:16:default@32"],
    ];
    for args in runs {
        let (mut paired, mut missing) = (0, Vec::new());
        unpaired(&json(args), "", &mut paired, &mut missing);
        missing.sort();
        missing.dedup();
        assert_eq!(missing, Vec::<String>::new(), "kuna {args:?}");
        assert!(paired > 0, "kuna {args:?} printed no address");
    }
}

#[test]
fn unpack_offsets_have_their_hex_strings() {
    let out = scratch_file("neolite-hex", "exe");
    let (stdout, stderr, code) =
        run_kuna(&["unpack", &fixture("neolite_packed_pe_i386.exe"), "-o", out.to_str().unwrap(), "--json"]);
    assert_eq!(code, 0, "{stderr}");
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    let rva = doc["import_directory"].as_u64().unwrap();
    assert_eq!(doc["import_directory_hex"], format!("{rva:#x}"));
}

/// A project index names each function by the string alone.
#[test]
fn a_project_index_address_is_a_hex_string() {
    let out = scratch_file("hex-index", "dir");
    let (_, stderr, code) =
        kuna(&["decompile-project", &fixture("fauxware"), "--layout", "per-function", "-o", out.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    let index = std::fs::read_to_string(out.join("index.jsonl")).unwrap();
    let rows: Vec<Value> = index.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|row| row["addr"].as_str().is_some_and(|addr| addr.starts_with("0x"))), "{index}");
    std::fs::remove_dir_all(&out).unwrap();
}

/// `address_hex` selects the function it came from in every command, here in an
/// image where the decimal digits of one address are another function's.
#[test]
fn a_hex_address_round_trips_where_the_decimal_is_mapped_too() {
    let pie = fixture("i386_pie_nl");
    let listing = json(&["functions", &pie, "--json"]);
    let row = |name: &str| {
        let rows = listing["functions"].as_array().unwrap();
        rows.iter().find(|row| row["name"] == name).unwrap_or_else(|| panic!("no {name}")).clone()
    };
    let (abort, xstrdup) = (row("abort"), row("xstrdup"));
    let (hex, decimal) = (abort["address_hex"].as_str().unwrap(), abort["address"].to_string());
    assert_eq!(xstrdup["address_hex"], format!("0x{decimal}"), "the digits name both");

    let named = |argument: &str| {
        let decompiled = json(&["decompile", &pie, "--addr", argument, "--json"]);
        let target = json(&["xrefs", &pie, "--to", argument, "--json"]);
        [decompiled["functions"][0]["name"].clone(), target["target"]["name"].clone()]
    };
    assert_eq!(named(hex), ["abort", "abort"]);
    // Nothing can tell a copied number from a bare hexadecimal one.
    assert_eq!(named(&decimal), ["xstrdup", "xstrdup"]);

    for command in ["disassemble", "read", "raw-pcode"] {
        let doc = json(&[command, &pie, hex, "--json"]);
        assert_eq!(doc["start_hex"], hex, "{command}");
    }
}

/// Where the image maps only the decimal reading, the message says so.
#[test]
fn an_unmapped_decimal_copy_is_explained() {
    let fauxware = fixture("fauxware");
    let hint = "addresses are hexadecimal, and 4196125 read as decimal is 0x40071d, which is mapped";
    let refused: &[&[&str]] = &[
        &["decompile", &fauxware, "4196125"],
        &["decompile", &fauxware, "--addr", "4196125"],
        &["decompile-all", &fauxware, "--addr", "4196125"],
        &["read", &fauxware, "4196125"],
        &["disassemble", &fauxware, "4196125"],
        &["raw-pcode", &fauxware, "4196125"],
    ];
    for args in refused {
        let (_, stderr, code) = kuna(args);
        assert_ne!(code, 0, "kuna {args:?}");
        assert!(stderr.contains(hint), "kuna {args:?}: {stderr}");
    }
    let doc = json(&["xrefs", &fauxware, "--to", "4196125", "--json"]);
    assert_eq!(doc["count"], 0);
    assert!(doc["coverage"]["notes"].to_string().contains(hint), "{doc}");

    // Neither reading is mapped, or the digits are no decimal number. 0x3e8 lies
    // inside the symbol table, which is listed at 0 and never loaded.
    for argument in ["0x1000", "0x9999999", "0xdeadbeef"] {
        let (_, stderr, code) = kuna(&["read", &fauxware, argument]);
        assert_ne!(code, 0);
        assert!(stderr.contains("no bytes mapped") && !stderr.contains("read as decimal"), "{stderr}");
        let (_, stderr, _) = kuna(&["xrefs", &fauxware, "--to", argument]);
        assert!(!stderr.contains("read as decimal"), "{stderr}");
    }

    // Zero-filled memory is mapped too: 6295632 is .bss, at 0x601050.
    let (_, stderr, _) = kuna(&["read", &fauxware, "6295632"]);
    assert!(stderr.contains("6295632 read as decimal is 0x601050, which is mapped"), "{stderr}");
}

/// `.debug_loc` is 0xe8d9 bytes listed at 0, so 0x9024 lies inside it. Nothing is
/// loaded there, and 9024 is a function.
#[test]
fn a_debug_section_does_not_hide_a_decimal_copy() {
    let binary = fixture("regglobal_fmt_x86_64");
    let hint = "9024 read as decimal is 0x2340, which is mapped";
    let (_, stderr, code) = kuna(&["read", &binary, "9024"]);
    assert_ne!(code, 0);
    assert!(stderr.contains(hint), "{stderr}");
    let doc = json(&["xrefs", &binary, "--to", "9024", "--json"]);
    assert!(doc["coverage"]["notes"].to_string().contains(hint), "{doc}");
}

/// A raw image refuses an entry while it loads, before any other lookup.
#[test]
fn a_raw_image_explains_a_decimal_entry() {
    let image = scratch_file("json-hex-raw", "bin");
    std::fs::write(&image, [0x31, 0xc0, 0xc3, 0x90]).unwrap();
    let image = image.to_str().unwrap();
    let raw = ["--raw-image", "--target", "x86:LE:64:default:gcc", "--base", "0x401000"];
    for command in [&["decompile", image, "4198400"][..], &["decompile-all", image, "--addr", "4198400"]] {
        let (_, stderr, code) = kuna(&[command, &raw].concat());
        assert_ne!(code, 0);
        assert!(stderr.contains("raw entry 0x4198400 is outside mapped range"), "{stderr}");
        assert!(stderr.contains("4198400 read as decimal is 0x401000, which is mapped"), "{stderr}");
    }
    let (_, stderr, _) = kuna(&[&["decompile", image, "0x1000"][..], &raw].concat());
    assert!(stderr.contains("outside mapped range") && !stderr.contains("read as decimal"), "{stderr}");
}
