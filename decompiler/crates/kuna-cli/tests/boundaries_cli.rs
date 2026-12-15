//! (kuna, issue #1971) `--boundaries`: a caller's map whose ranges are whole
//! functions, `--strict-boundaries`, which makes the map the whole inventory,
//! and `decompile-project --layout per-function`.

use crate::common;

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

const PE: &str = "pe_addrtaken_x86_64.exe";
/// The first range covers `sub_140001000` and the start discovery finds at
/// `0x140001010`; the second is `sub_140001040` exactly.
const MAP: &str = "# two of six\n0x140001000-0x140001030=merged\n0x140001040+18\n";

fn kuna(args: &[&str], stdin: Option<&str>) -> (String, String, i32) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn kuna");
    if let Some(text) = stdin {
        child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    }
    let out = child.wait_with_output().unwrap();
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
        out.status.code().expect("exit code"),
    )
}

fn ok(args: &[&str]) -> (String, String) {
    let (stdout, stderr, code) = kuna(args, None);
    assert_eq!(code, 0, "{args:?}: {stderr}");
    (stdout, stderr)
}

fn json(stdout: &str) -> serde_json::Value {
    serde_json::from_str(stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"))
}

fn rows(doc: &serde_json::Value) -> Vec<(String, String, u64)> {
    doc["functions"]
        .as_array()
        .expect("functions array")
        .iter()
        .map(|row| {
            (
                row["address_hex"].as_str().unwrap_or_default().to_string(),
                row["name"].as_str().unwrap().to_string(),
                row["size"].as_u64().unwrap_or(0),
            )
        })
        .collect()
}

fn map_file(text: &str) -> String {
    let path = common::scratch_file("boundaries", "txt");
    std::fs::write(&path, text).unwrap();
    format!("@{}", path.display())
}

fn addresses(doc: &serde_json::Value) -> Vec<String> {
    rows(doc).into_iter().map(|(address, _, _)| address).collect()
}

/// Inside a listed range the listed start is the only entry; outside, discovery
/// keeps what it found. `--define-function` with the same lines keeps both.
#[test]
fn a_listed_range_replaces_discovery_inside_it() {
    let pe = common::fixture(PE);
    let map = map_file(MAP);
    let layered = json(&ok(&["functions", &pe, "--json", "--define-function", &map]).0);
    assert!(addresses(&layered).contains(&"0x140001010".to_string()), "{layered}");
    assert!(layered.get("boundaries").is_none(), "{layered}");

    let (stdout, stderr) = ok(&["functions", &pe, "--json", "--boundaries", &map]);
    assert!(stderr.is_empty(), "{stderr}");
    let doc = json(&stdout);
    assert_eq!(
        rows(&doc),
        vec![
            ("0x140001000".into(), "merged".into(), 0x30),
            ("0x140001030".into(), "sub_140001030".into(), 0x10),
            ("0x140001040".into(), "sub_140001040".into(), 18),
            ("0x140001052".into(), "sub_140001052".into(), 0x5e),
            ("0x1400010b0".into(), "sub_1400010b0".into(), 0x3a),
        ]
    );
    assert_eq!(
        doc["boundaries"],
        serde_json::json!({"ranges": 2, "dropped_inside": 1, "unlisted": 3, "strict": false})
    );
    assert!(doc.get("warnings").is_none(), "a run that is not strict warns of nothing: {doc}");

    // The whole-binary decompile takes the same inventory: one `merged` body, no
    // fragment at 0x140001010.
    let all = json(&ok(&["decompile-all", &pe, "--json", "--boundaries", &map]).0);
    let names: Vec<&str> =
        all["functions"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["merged", "sub_140001030", "sub_140001040", "sub_140001052", "sub_1400010b0"]);
    assert_eq!(all["boundaries"]["dropped_inside"], 1);
}

/// A symbol-table name inside a range leaves the inventory, and its symbol still
/// names the calls to it.
#[test]
fn a_named_entry_inside_a_range_leaves_the_inventory_but_keeps_its_name() {
    let bin = common::fixture("fauxware");
    let range = "0x4006ed-0x40071d=verdict";
    let doc = json(&ok(&["functions", &bin, "--json", "--boundaries", range]).0);
    let names: Vec<String> = rows(&doc).into_iter().map(|(_, name, _)| name).collect();
    assert!(names.contains(&"verdict".to_string()), "{names:?}");
    assert!(!names.contains(&"accepted".to_string()) && !names.contains(&"rejected".to_string()), "{names:?}");
    assert_eq!(doc["boundaries"]["dropped_inside"], 1, "{doc}");

    let (c, _) = ok(&["decompile-all", &bin, "--boundaries", range, "--functions", "main,verdict"]);
    assert!(c.contains("    rejected();"), "{c}");
    assert!(c.contains("// Function: verdict @ 0x4006ed"), "{c}");
}

/// A Thumb range written as the symbol table writes it, with the state bit in
/// the start, keeps its size: `level` is `0x20008..0x20016`, so `pick`, which
/// starts at its end, is not inside it.
#[test]
fn a_thumb_range_with_the_state_bit_keeps_its_size() {
    let bin = common::fixture("callerargs_thumb");
    for range in ["0x20009+14", "0x20009-0x20017", "0x20008+14"] {
        let doc = json(&ok(&["functions", &bin, "--json", "--boundaries", range]).0);
        let rows = rows(&doc);
        assert!(rows.contains(&("0x20008".into(), "level".into(), 14)), "{range}: {rows:?}");
        assert!(rows.contains(&("0x20016".into(), "pick".into(), 12)), "{range}: {rows:?}");
        assert_eq!(doc["boundaries"]["dropped_inside"], 0, "{range}: {doc}");
    }
}

/// `--strict-boundaries`: the inventory is the map, and each entry discovery would
/// have kept outside it is a `warnings` entry and one stderr line.
#[test]
fn strict_boundaries_drop_and_report_every_unlisted_start() {
    let pe = common::fixture(PE);
    let map = map_file(MAP);
    let (stdout, stderr) = ok(&["functions", &pe, "--json", "--boundaries", &map, "--strict-boundaries"]);
    let doc = json(&stdout);
    assert_eq!(addresses(&doc), ["0x140001000", "0x140001040"]);
    assert_eq!(doc["boundaries"]["strict"], true);
    assert_eq!(doc["boundaries"]["unlisted"], 3);
    assert_eq!(
        doc["warnings"],
        serde_json::json!([
            "0x140001030: a start discovery found outside every --boundaries range; dropped by --strict-boundaries",
            "0x140001052: a start discovery found outside every --boundaries range; dropped by --strict-boundaries",
            "0x1400010b0: a start discovery found outside every --boundaries range; dropped by --strict-boundaries",
        ])
    );
    assert_eq!(
        stderr.matches("warning: --strict-boundaries dropped 3 function starts outside every --boundaries range: \
             0x140001030, 0x140001052, 0x1400010b0").count(),
        1,
        "{stderr}"
    );

    let all = json(&ok(&["decompile-all", &pe, "--json", "--boundaries", &map, "--strict-boundaries"]).0);
    assert_eq!(all["count"], 2);
    assert_eq!(all["warnings"], doc["warnings"]);

    // A named entry outside the map is reported by name, and a
    // `--define-function` outside it is the caller's own listing, so it stays.
    let bin = common::fixture("fauxware");
    let doc = json(&ok(&[
        "functions", &bin, "--json", "--boundaries", "0x40071d+0xc3", "--strict-boundaries",
        "--define-function", "0x400664",
    ]).0);
    assert_eq!(addresses(&doc), ["0x400664", "0x40071d"]);
    let warnings: Vec<&str> = doc["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
    assert!(warnings.contains(&"0x4006fd rejected: an entry outside every --boundaries range; dropped by --strict-boundaries"), "{warnings:?}");
    assert!(!warnings.iter().any(|w| w.starts_with("0x400664")), "{warnings:?}");
}

/// The map is applied whole or not at all, from a file, inline or stdin.
#[test]
fn a_map_that_cannot_be_honored_is_refused() {
    let pe = common::fixture(PE);
    let refused = |args: &[&str], stdin: Option<&str>| {
        let (stdout, stderr, code) = kuna(args, stdin);
        assert_eq!(code, 2, "{args:?}: {stdout}{stderr}");
        stderr
    };
    let stderr = refused(&["functions", &pe, "--boundaries", "0x140001000"], None);
    assert!(stderr.contains("error: --boundaries \"0x140001000\": names no end; a range is START-END"), "{stderr}");

    let map = map_file("0x140001000-0x140001030\n0x140001040 0x140001052\n0x140001060\n");
    let path = map.trim_start_matches('@').to_string();
    let stderr = refused(&["functions", &pe, "--boundaries", &map], None);
    assert!(
        stderr.contains(&format!(
            "error: --boundaries @{path}: 2 of 3 ranges do not parse, so none was applied:\n  \
             {path}:2: \"0x140001040 0x140001052\": \"0x140001040 0x140001052\" is two words; write \
             0x140001040-0x140001052 if 0x140001052 is the exclusive end, or 0x140001040+0x140001052 if \
             it is the size\n  {path}:3: \"0x140001060\": names no end\neach line is START-END"
        )),
        "{stderr}"
    );

    let stderr = refused(
        &["functions", &pe, "--boundaries", "@-", "--define-function", "0x140001010=inner"],
        Some("0x140001000-0x140001040\n0x140001030+0x20\n"),
    );
    assert!(
        stderr.contains(
            "error: --boundaries: 2 conflicts in the map, so none of it was applied:\n  \
             0x140001000-0x140001040 overlaps 0x140001030-0x140001050\n  \
             --define-function 0x140001010=inner lies inside 0x140001000-0x140001040\n\
             each range is one whole function, so no two may share a byte"
        ),
        "{stderr}"
    );

    // A bare file name or `-` is a range that does not parse; the error says
    // how to read the file instead.
    let stderr = refused(&["functions", &pe, "--boundaries", &path], None);
    assert!(stderr.contains(&format!("write --boundaries @{path}")), "{stderr}");
    let stderr = refused(&["functions", &pe, "--boundaries", "-"], None);
    assert!(stderr.contains("write --boundaries @-"), "{stderr}");

    let stderr = refused(&["functions", &pe, "--strict-boundaries"], None);
    assert!(stderr.contains("error: --strict-boundaries needs --boundaries"), "{stderr}");

    // Standard input and a repeated identical line are fine.
    let (stdout, stderr, code) =
        kuna(&["functions", &pe, "--json", "--boundaries", "@-"], Some("0x140001040+18\n0x140001040-0x140001052\n"));
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(json(&stdout)["boundaries"]["ranges"], 1);
}

/// A `--jobs` worker reads the map, and the `--define-function` declarations,
/// from the pool's scratch directory, so the pool's document is the serial one
/// and a large map fits.
#[test]
fn jobs_workers_apply_the_same_map() {
    let pe = common::fixture(PE);
    let map = map_file(MAP);
    for strict in [&[][..], &["--strict-boundaries"]] {
        let run = |jobs: &str| {
            let mut args = vec![
                "decompile-all", pe.as_str(), "--json", "--boundaries", map.as_str(),
                "--option", "protoorder", "off", "--jobs", jobs,
            ];
            args.extend_from_slice(strict);
            ok(&args).0
        };
        assert_eq!(run("1"), run("2"), "{strict:?}");
    }

    // 150,000 declarations as worker arguments exceeded the argument-list limit,
    // so every worker failed to start.
    let decls = map_file(&"0x140001040+18=sized\n".repeat(150_000));
    let (stdout, stderr) = ok(&["decompile-all", &pe, "--json", "--define-function", &decls, "--jobs", "2"]);
    assert!(!stdout.contains("cannot spawn worker"), "{stdout}");
    assert_eq!(json(&stdout)["functions"].as_array().unwrap().iter().filter(|f| f["error"].is_null()).count(), 6, "{stderr}");
}

fn read(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name)).unwrap_or_else(|e| panic!("{}: {e}", dir.join(name).display()))
}

/// The per-function files, concatenated in index order after the single `.c`'s
/// include line.
fn concatenated(dir: &Path, file_name: &str) -> String {
    let include = format!("#include \"../../{file_name}.h\"\n\n");
    let mut c = format!("#include \"{file_name}.h\"\n\n");
    for line in read(dir, "index.jsonl").lines() {
        let row = json(line);
        let path = row["path"].as_str().unwrap_or_else(|| panic!("no path: {line}"));
        let addr = row["addr"].as_str().unwrap();
        let window = u64::from_str_radix(addr.trim_start_matches("0x"), 16).unwrap() & !0xffff;
        assert_eq!(path, format!("funcs/0x{window:x}/{addr}.c"));
        assert!(row.get("c_offset").is_none(), "{line}");
        let text = read(dir, path);
        c.push_str(text.strip_prefix(&include).unwrap_or_else(|| panic!("{path}: {text}")));
    }
    c
}

/// Files a per-function export did not write, beside the ones it did: names
/// outside its scheme (a leading zero, `_1`, `_02`, an address outside its
/// window, a window that is not 64 KiB-aligned) are left alone.
const OWN_FILES: [&str; 8] = [
    "funcs/notes.c",
    "funcs/mine/0x10.c",
    "funcs/0x140000000/notes.txt",
    "funcs/0x140000000/0x0140001000.c",
    "funcs/0x140000000/0x140001000_1.c",
    "funcs/0x140000000/0x140001000_02.c",
    "funcs/0x140000000/0x10.c",
    "funcs/0x10/0x10.c",
];

/// `--layout per-function` holds the single export's `.c`, one function per
/// file, under every writer; the `.h` and `.asm` are the single export's
/// (`--stream` writes all three in decompile order).
#[test]
fn a_per_function_export_holds_the_single_c_one_function_per_file() {
    let pe = common::fixture(PE);
    let root = common::scratch_file("layout", "d");
    let single = root.join("single");
    ok(&["decompile-project", &pe, "-o", single.to_str().unwrap()]);
    assert!(!single.join("index.jsonl").exists() && !single.join("funcs").exists());
    let c = read(&single, &format!("{PE}.c"));
    for mode in [&[][..], &["--progress"], &["--stream"], &["--jobs", "2"]] {
        let dir = root.join(format!("per{}", mode.join("")));
        // A previous export's bodies are replaced, not left beside the index,
        // and a file the export did not write is left alone.
        std::fs::create_dir_all(dir.join("funcs/0x0")).unwrap();
        std::fs::write(dir.join("funcs/0x0/0x10.c"), "stale").unwrap();
        std::fs::write(dir.join("funcs/0x0/0x10_2.c"), "stale").unwrap();
        std::fs::write(dir.join(format!("{PE}.c")), "stale").unwrap();
        std::fs::create_dir_all(dir.join("funcs/0x140000000")).unwrap();
        std::fs::create_dir_all(dir.join("funcs/mine")).unwrap();
        std::fs::create_dir_all(dir.join("funcs/0x10")).unwrap();
        for own in OWN_FILES {
            std::fs::write(dir.join(own), "mine").unwrap();
        }
        let mut args = vec!["decompile-project", pe.as_str(), "-o", dir.to_str().unwrap(), "--layout", "per-function"];
        args.extend_from_slice(mode);
        let (stdout, _) = ok(&args);
        assert!(stdout.contains("funcs/ (6 files, "), "{stdout}");
        assert!(!dir.join(format!("{PE}.c")).exists(), "{mode:?}");
        assert!(!dir.join("funcs/0x0").exists(), "{mode:?}");
        for own in OWN_FILES {
            assert_eq!(read(&dir, own), "mine", "{mode:?}");
        }
        let joined = concatenated(&dir, PE);
        if mode == ["--stream"] {
            let sorted = |text: &str| {
                let mut lines: Vec<&str> = text.lines().collect();
                lines.sort_unstable();
                lines.join("\n")
            };
            assert_eq!(sorted(&joined), sorted(&c), "--stream writes in decompile order");
        } else {
            assert_eq!(joined, c, "{mode:?}");
            for artifact in [format!("{PE}.h"), format!("{PE}.asm")] {
                assert_eq!(read(&dir, &artifact), read(&single, &artifact), "{mode:?}");
            }
        }
        assert!(read(&dir, "README.md").contains("`funcs/0x<window>/0x<addr>.c`"), "{mode:?}");
    }

    // One file per listed range under a strict map.
    let dir = root.join("strict");
    let map = map_file(MAP);
    ok(&[
        "decompile-project", &pe, "-o", dir.to_str().unwrap(), "--layout", "per-function",
        "--boundaries", &map, "--strict-boundaries",
    ]);
    let index = read(&dir, "index.jsonl");
    let paths: Vec<String> = index.lines().map(|line| json(line)["path"].as_str().unwrap().to_string()).collect();
    assert_eq!(paths, ["funcs/0x140000000/0x140001000.c", "funcs/0x140000000/0x140001040.c"]);
    assert!(read(&dir, "funcs/0x140000000/0x140001000.c").contains("// Function: merged @ 0x140001000"));

    // The map as the selection too: the issue's invocation, one file per range.
    let dir = root.join("selected");
    ok(&[
        "decompile-project", &pe, "-o", dir.to_str().unwrap(), "--layout", "per-function",
        "--boundaries", &map, "--addr", &map,
    ]);
    assert_eq!(read(&dir, "index.jsonl"), index);

    let (_, stderr, code) = kuna(&["decompile-project", &pe, "--layout", "files"], None);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("invalid --layout value \"files\" (single or per-function)"), "{stderr}");
}

/// A per-function export never follows a link: a `funcs/` or a window folder
/// that is a symlink is unlinked and replaced by a real folder, and what it
/// pointed at is left as it was, under every writer.
#[cfg(unix)]
#[test]
fn a_per_function_export_never_follows_a_symlink() {
    let pe = common::fixture(PE);
    let root = common::scratch_file("layout-links", "d");
    let victims = ["0x140001000.c", "0x140001010.c", "0x999.c"];
    for mode in [&[][..], &["--progress"], &["--stream"], &["--jobs", "2"]] {
        for linked in ["funcs", "funcs/0x140000000"] {
            let tag = format!("{}{}", mode.join(""), linked.replace('/', "-"));
            let dir = root.join(format!("out{tag}"));
            let elsewhere = root.join(format!("elsewhere{tag}"));
            let targets = if linked == "funcs" { elsewhere.join("0x140000000") } else { elsewhere.clone() };
            std::fs::create_dir_all(&targets).unwrap();
            for name in victims {
                std::fs::write(targets.join(name), "mine").unwrap();
            }
            std::fs::create_dir_all(dir.join(linked).parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&elsewhere, dir.join(linked)).unwrap();

            let mut args = vec!["decompile-project", pe.as_str(), "-o", dir.to_str().unwrap(), "--layout", "per-function"];
            args.extend_from_slice(mode);
            ok(&args);
            for name in victims {
                assert_eq!(read(&targets, name), "mine", "{tag}: {name}");
            }
            assert_eq!(std::fs::read_dir(&targets).unwrap().count(), victims.len(), "{tag}");
            for folder in ["funcs", "funcs/0x140000000"] {
                let meta = std::fs::symlink_metadata(dir.join(folder)).unwrap();
                assert!(meta.is_dir() && !meta.file_type().is_symlink(), "{tag}: {folder}");
            }
            concatenated(&dir, PE);
        }
    }
}
