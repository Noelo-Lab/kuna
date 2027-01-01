//! `kuna bsim` end to end: build a corpus from a real binary and query it.
//!
//! Exercise fixed profiles, retryable/serialized appends, and self-matches.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

use crate::common;

/// A small stripped x86-64 ELF; the fixture README pins its function addresses.
fn binary() -> String {
    common::repo_root()
        .join("tests/fixtures/fid/callees/prog")
        .to_str()
        .unwrap()
        .to_owned()
}

fn weights(dir: &Path, profile: &str, settings: &str) {
    // A deterministic scoring fixture in the stock XML shape. The tests do
    // not skip on machines that lack an installed Ghidra.
    let xml = format!(
        "<weights settings=\"{settings}\"><weightfactory scale=\"1\" addend=\"1\">\
         <weightnorm>1</weightnorm><probflip0>1</probflip0><probflip1>1</probflip1>\
         <probdiff0>1</probdiff0><probdiff1>1</probdiff1>{}{}</weightfactory>\
         <idflookup/></weights>",
        "<idf>1</idf>".repeat(512),
        "<tf>1</tf>".repeat(64),
    );
    std::fs::write(dir.join(format!("lshweights_{profile}.xml")), xml).unwrap();
}

fn kuna_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kuna"));
    command
        .env("SLEIGHHOME", common::repo_root().join("specs"))
        .env_remove("KUNA_BSIM_WEIGHTS");
    command
}

fn successful(output: Output) -> Output {
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    output
}

fn info(corpus: &str) -> Value {
    let output = successful(kuna(&["bsim", "info", corpus, "--json"]));
    serde_json::from_slice(&output.stdout).expect("info JSON")
}

fn build_capped(bin: &str, corpus: &str, cap: &str) -> Output {
    kuna(&["bsim", "build", bin, "-o", corpus, "--max-functions", cap])
}

fn query(bin: &str, corpus: &str, addr: &str, floor: &str) -> Output {
    kuna(&[
        "bsim", "query", bin, "--corpus", corpus, "--address", addr,
        "--min-similarity", floor, "--json",
    ])
}

fn assert_error(output: Output, message: &str) {
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(message), "{stderr}");
}

fn kuna(args: &[&str]) -> Output {
    kuna_command().args(args)
        .output()
        .expect("run kuna bsim")
}

#[test]
fn a_capped_ingest_can_be_retried_without_duplicate_signatures() {
    let scratch = tempfile::tempdir().unwrap();
    weights(scratch.path(), "64", "0x49");
    let path = scratch.path().join("prog.kbsm");
    let corpus = path.to_str().unwrap();
    let bin = binary();
    successful(build_capped(&bin, corpus, "1"));
    let doc = info(corpus);
    assert_eq!(doc["profile"], "64");
    assert_eq!(doc["settings"], "0x49");
    assert_eq!(doc["functions"], 1);
    assert_eq!(doc["executables"].as_array().unwrap().len(), 1);
    assert_eq!(doc["executables"][0]["name"], "prog");
    assert_eq!(doc["executables"][0]["architecture"], "x86:LE:64:default");
    assert_eq!(doc["executables"][0]["compiler"], "gcc");
    assert_eq!(doc["executables"][0]["md5"], "59377642fb56e661dd49b2076b60f8c8");
    assert_eq!(doc["executables"][0]["complete"], false);

    let previous = std::fs::read(&path).unwrap();
    successful(build_capped(&bin, corpus, "1"));
    assert_eq!(std::fs::read(&path).unwrap(), previous);

    successful(build_capped(&bin, corpus, "2"));
    let doc = info(corpus);
    assert_eq!(doc["functions"], 2);
    assert_eq!(doc["executables"].as_array().unwrap().len(), 1);
    assert_eq!(doc["executables"][0]["functions"], 2);

    let i386 = common::fixture("x86listingswitch_i386");
    let previous = std::fs::read(&path).unwrap();
    assert_error(
        build_capped(&i386, corpus, "1"),
        "incompatible with corpus profile 64",
    );
    assert_error(
        query(&i386, corpus, "0x100000", "0.7"),
        "incompatible with corpus profile 64",
    );
    assert_eq!(std::fs::read(&path).unwrap(), previous);
}

#[test]
fn a_nosize_corpus_signs_and_queries_mixed_widths_with_its_own_weights() {
    let scratch = tempfile::tempdir().unwrap();
    weights(scratch.path(), "nosize", "0x4d");
    let path = scratch.path().join("prog.kbsm");
    let corpus = path.to_str().unwrap();
    let bin = binary();
    successful(kuna(&["bsim", "build", &bin, "-o", corpus, "--profile", "nosize"]));
    let i386 = common::fixture("x86listingswitch_i386");
    successful(build_capped(&i386, corpus, "1"));
    let stored = info(corpus);
    assert_eq!(stored["profile"], "nosize");
    assert_eq!(stored["settings"], "0x4d");
    assert_eq!(stored["executables"].as_array().unwrap().len(), 2);
    assert_eq!(stored["executables"][1]["architecture"], "x86:LE:32:default");

    let queried = successful(query(&bin, corpus, "0x401000", "0.99999999"));
    let doc: Value = serde_json::from_slice(&queried.stdout).expect("query JSON");
    assert_eq!(doc["function"]["address"], "0x401000");
    assert_eq!(doc["profile"], "nosize");
    assert_eq!(doc["settings"], "0x4d");
    assert_eq!(doc["considered"], stored["functions"], "{doc}");
    let exact = doc["matches"].as_array().unwrap().iter()
        .find(|m| m["address"] == "0x401000" && m["executable"] == "prog")
        .unwrap_or_else(|| panic!("missing self-match: {doc}"));
    assert!((exact["similarity"].as_f64().unwrap() - 1.0).abs() < 1e-9, "{exact}");
    assert!(exact["significance"].as_f64().unwrap() > 0.0, "{exact}");

    let strict = successful(query(&bin, corpus, "0x401000", "1.5"));
    let doc: Value = serde_json::from_slice(&strict.stdout).expect("query JSON");
    assert!(doc["matches"].as_array().unwrap().is_empty());
    let reason = doc["reason"].as_str().expect("a reason");
    assert!(reason.contains("1.50"), "{reason}");
    assert_error(query(&bin, corpus, "0x401000", "NaN"), "needs a finite number");

    let previous = std::fs::read(&path).unwrap();
    weights(scratch.path(), "nosize", "0x49");
    assert_error(query(&bin, corpus, "0x401000", "0.7"), "stored settings 0x4d");
    assert_error(build_capped(&i386, corpus, "2"), "stored settings 0x4d");
    assert_eq!(std::fs::read(&path).unwrap(), previous);
}

#[test]
fn concurrent_appends_preserve_both_inputs() {
    let scratch = tempfile::tempdir().unwrap();
    weights(scratch.path(), "64", "0x49");
    let path = scratch.path().join("corpus.kbsm");
    let corpus = path.to_str().unwrap();
    let bin = binary();
    let other = scratch.path().join("other");
    let mut bytes = std::fs::read(&bin).unwrap();
    bytes.push(0); // Keep identical executable code but give the file a distinct MD5.
    std::fs::write(&other, bytes).unwrap();

    let first = std::thread::scope(|scope| {
        let first = scope.spawn(|| build_capped(&bin, corpus, "1"));
        successful(build_capped(other.to_str().unwrap(), corpus, "1"));
        first.join().unwrap()
    });
    successful(first);
    let doc = info(corpus);
    assert_eq!(doc["functions"], 2);
    let names: Vec<&str> = doc["executables"].as_array().unwrap().iter()
        .map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"prog") && names.contains(&"other"), "{doc}");
}

/// Each program runs `if (b) return ...;` and then one more instruction, which is
/// a return, bytes that are no instruction, or an instruction without p-code.
#[test]
fn a_record_says_that_its_function_ran_into_bad_or_unimplemented_code() {
    use kuna_analysis::analyzers::bsim::corpus::BsimCorpus;

    const X86_64: (u8, &[u8]) = (62, &[
        0x0f, 0xaf, 0xff, // imul edi, edi
        0x8d, 0x44, 0x37, 0x07, // lea eax, [rdi + rsi + 7]
        0x85, 0xf6, 0x74, 0x06, // test esi, esi; je past the return
        0x31, 0xd0, 0x0f, 0xaf, 0xc6, 0xc3, // xor eax, edx; imul eax, esi; ret
    ]);
    const AARCH64: (u8, &[u8]) = (183, &[
        0x00, 0x7c, 0x00, 0x1b, 0x00, 0x00, 0x01, 0x0b, // mul w0, w0, w0; add w0, w0, w1
        0x81, 0x00, 0x00, 0x34, // cbz w1, past the return
        0x00, 0x00, 0x02, 0x4a, 0x00, 0x7c, 0x01, 0x1b, // eor w0, w0, w2; mul w0, w0, w1
        0xc0, 0x03, 0x5f, 0xd6, // ret
    ]);
    let scratch = tempfile::tempdir().unwrap();
    let original = std::fs::read(binary()).unwrap();
    for (name, (machine, body), last, unimplemented, bad_data) in [
        ("x86-ret", X86_64, &[0xc3][..], false, false),
        ("x86-bad", X86_64, &[0x06], false, true),
        ("arm-ret", AARCH64, &[0xc0, 0x03, 0x5f, 0xd6], false, false),
        ("arm-setffr", AARCH64, &[0x00, 0x90, 0x2c, 0x25], true, false),
    ] {
        let mut image = original.clone();
        image[18] = machine; // e_machine
        let code = [body, last].concat();
        image[0x1000..0x1000 + code.len()].copy_from_slice(&code); // 0x401000
        let bin = scratch.path().join(name);
        std::fs::write(&bin, image).unwrap();
        let corpus = scratch.path().join(format!("{name}.kbsm"));
        successful(build_capped(bin.to_str().unwrap(), corpus.to_str().unwrap(), "1"));
        let stored = BsimCorpus::load(&std::fs::read(&corpus).unwrap()).unwrap();
        let record = stored.executables()[0].function_at(0x401000).expect(name);
        assert_eq!((record.has_unimplemented, record.has_bad_data), (unimplemented, bad_data), "{name}");
    }
}

#[test]
fn a_malformed_corpus_is_reported_not_panicked_on() {
    let scratch = tempfile::tempdir().unwrap();
    let bad = scratch.path().join("bad.kbsm");
    std::fs::write(&bad, b"not a corpus at all").unwrap();
    let info = kuna(&["bsim", "info", bad.to_str().unwrap(), "--json"]);
    assert_ne!(info.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&info.stderr);
    assert!(stderr.contains("bsim"), "{stderr}");

    let missing = kuna(&["bsim", "info", scratch.path().join("nope.kbsm").to_str().unwrap()]);
    assert_ne!(missing.status.code(), Some(0));

    let old = scratch.path().join("old.kbsm");
    std::fs::write(&old, b"KBSM\x01\0\0\0").unwrap();
    assert_error(kuna(&["bsim", "info", old.to_str().unwrap()]), "rebuild");
}

#[test]
fn local_bsim_builds_and_queries_without_external_weights() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("standalone.kbsm");
    let corpus = path.to_str().unwrap();
    let bin = binary();
    let invoke = |argv: &[&str]| {
        successful(kuna_command().env("PATH", scratch.path()).args(argv).output().unwrap())
    };

    invoke(&["bsim", "build", &bin, "-o", corpus, "--max-functions", "1"]);
    let result = invoke(&["bsim", "query", &bin, "--corpus", corpus, "--address",
        "0x401000", "--json"]);
    let doc: Value = serde_json::from_slice(&result.stdout).unwrap();
    let top = &doc["matches"][0];
    assert_eq!(top["address"], "0x401000");
    assert!((top["similarity"].as_f64().unwrap() - 1.0).abs() < 1e-9, "{doc}");
    assert!(top["significance"].as_f64().unwrap() > 0.0, "{doc}");
}

#[test]
fn offline_compare_decompiles_both_entries_without_database() {
    let scratch = tempfile::tempdir().unwrap();
    let bin = binary();
    let result = successful(kuna_command().env("PATH", scratch.path())
        .args(["bsim", "compare", &bin, "--address", "0x401000", "--reference", &bin,
            "--reference-address", "0x401020", "--json"])
        .output().unwrap());
    let doc: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(doc["match"].is_null(), "{doc}");
    assert_eq!(doc["source"]["address"], "0x401000");
    assert_eq!(doc["reference"]["address"], "0x401020");
    assert_eq!(doc["source"]["code"]["complete"], true);
    assert_eq!(doc["reference"]["code"]["complete"], true);
    assert!(doc["reference"]["executable_md5"].is_null(), "{doc}");
    assert_eq!(doc["reference"]["identity_verified"], false);
    let diff = doc["diff"].as_str().unwrap();
    assert!(diff.lines().any(|line| line.starts_with("- ") && line.contains("return")), "{doc}");
    assert!(diff.lines().any(|line| line.starts_with("+ ") && line.contains("return")), "{doc}");
}

#[test]
fn query_requires_one_selector_and_a_positive_match_limit() {
    let scratch = tempfile::tempdir().unwrap();
    let absent = scratch.path().join("absent.kbsm");
    let base = ["bsim", "query", "unused", "--corpus", absent.to_str().unwrap()];
    for (tail, reason) in [
        (&["--address", "0x401000", "--name", "main"][..], "choose exactly one"),
        (&["--address", "0x401000", "--max-matches", "0"][..], "--max-matches must be positive"),
    ] {
        let output = kuna_command().args(base).args(tail).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert_error(output, reason);
    }
}

#[test]
fn relocatable_externals_are_not_signed_or_compared_as_code() {
    use kuna_analysis::analyzers::bsim::corpus::BsimCorpus;

    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("ptx.kbsm");
    let corpus = path.to_str().unwrap();
    let bin = common::fixture("ptx.o");
    let externals = ["xnmalloc", "xstrtoimax"];
    let listing = successful(kuna(&["functions", &bin, "--json"]));
    let listing: Value = serde_json::from_slice(&listing.stdout).unwrap();
    let addresses = externals.map(|name| {
        let entry = listing["functions"].as_array().unwrap().iter()
            .find(|entry| entry["name"] == name).unwrap_or_else(|| panic!("missing external {name}"));
        entry["address"].as_u64().unwrap()
    });
    let output = successful(kuna(&["bsim", "build", &bin, "-o", corpus]));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("without a local body were not stored"), "{stdout}");
    let stored = BsimCorpus::load(&std::fs::read(&path).unwrap()).unwrap();
    for address in addresses {
        assert!(stored.executables()[0].function_at(address).is_none());
    }
    assert_error(kuna(&["bsim", "query", &bin, "--corpus", corpus, "--name", externals[0]]),
        "does not have a local function body");

    let reference = format!("{:#x}", addresses[1]);
    let output = successful(kuna(&["bsim", "compare", &bin, "--name", externals[0], "--reference",
        &bin, "--reference-address", &reference, "--json"]));
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(doc["diff"].is_null(), "{doc}");
    for (side, name) in ["source", "reference"].into_iter().zip(externals) {
        assert_eq!(doc[side]["name"], name);
        let code = &doc[side]["code"];
        assert_eq!(code["complete"], false, "{doc}");
        assert!(code["text"].as_str().unwrap().contains("external symbol -- no code"), "{doc}");
        assert!(code["error"].as_str().unwrap().contains("no local function body"), "{doc}");
    }
}

#[test]
fn an_import_pointer_keeps_its_iat_diagnostic() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("x86.kbsm");
    let corpus = path.to_str().unwrap();
    let i386 = common::fixture("x86listingswitch_i386");
    successful(build_capped(&i386, corpus, "1"));
    let bin = common::fixture("pe_iatincode_i386.exe");
    let reason = "the IAT slot contains a loader-written pointer, not a function body";
    assert_error(query(&bin, corpus, "0x401000", "0.7"), reason);

    let output = successful(kuna(&["bsim", "compare", &bin, "--address", "0x401000",
        "--reference", &bin, "--reference-address", "0x401000", "--json"]));
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(doc["diff"].is_null(), "{doc}");
    for side in ["source", "reference"] {
        let code = &doc[side]["code"];
        assert_eq!(code["complete"], false, "{doc}");
        assert!(code["text"].is_null(), "{doc}");
        assert!(code["error"].as_str().unwrap().contains(reason), "{doc}");
    }
}

#[test]
fn fileset_views_cannot_share_a_local_corpus_record() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("fileset.kbsm");
    let bin = common::fixture("kernelcache/fileset_calls.macho");
    for (choice, capped) in [("auto", false), ("com.example.driver.PMGR", true)] {
        let mut cmd = kuna_command();
        cmd.env("KUNA_KERNELCACHE", choice).args(["bsim", "build", &bin, "-o", path.to_str().unwrap()]);
        if capped {
            cmd.args(["--max-functions", "1"]);
        }
        let output = cmd.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_error(output, "Mach-O fileset collections cannot be stored");
        assert!(!path.exists());
        assert!(!scratch.path().join("fileset.kbsm.lock").exists());
    }
}

#[cfg(unix)]
#[test]
fn a_rewritten_corpus_keeps_its_mode_and_a_new_one_follows_the_umask() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("shared.kbsm");
    let corpus = path.to_str().unwrap();
    let bin = binary();
    let mode = || std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    successful(Command::new("sh")
        .env("SLEIGHHOME", common::repo_root().join("specs"))
        .env_remove("KUNA_BSIM_WEIGHTS")
        .args(["-c", "umask 022 && exec \"$0\" \"$@\"", env!("CARGO_BIN_EXE_kuna")])
        .args(["bsim", "build", &bin, "-o", corpus, "--max-functions", "1"])
        .output().unwrap());
    assert_eq!(mode(), 0o644);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    successful(build_capped(&bin, corpus, "2"));
    assert_eq!(info(corpus)["functions"], 2);
    assert_eq!(mode(), 0o640);
}

#[test]
fn a_directory_output_is_refused_without_a_stray_lock() {
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path().join("corpora");
    std::fs::create_dir(&dir).unwrap();
    assert_error(kuna(&["bsim", "build", &binary(), "-o", dir.to_str().unwrap()]), "is a directory");
    let entries: Vec<_> = std::fs::read_dir(scratch.path()).unwrap()
        .map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(entries, ["corpora"]);
}

#[test]
fn info_escapes_control_characters_stored_in_a_corpus() {
    use kuna_analysis::analyzers::bsim::corpus::{BsimCorpus, CorpusExecutable};
    use kuna_analysis::analyzers::bsim::lshweights::LshProfile;
    use kuna_analysis::analyzers::bsim::signature::BsimSignature;

    let mut corpus = BsimCorpus::new(0x49, LshProfile::Size64).unwrap();
    corpus.insert_executable(CorpusExecutable {
        name: "evil\u{1b}]0;title\u{7}".into(),
        architecture: "x86:LE:64:default".into(),
        compiler: "gcc\u{1b}[2J".into(),
        md5: "aa".into(),
        complete: true,
        functions: vec![BsimSignature {
            name: "f".into(),
            address: 0x401000,
            settings: 0x49,
            features: vec![1, 2, 3],
            has_unimplemented: false,
            has_bad_data: false,
        }],
    }).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("crafted.kbsm");
    std::fs::write(&path, corpus.serialize()).unwrap();
    let output = successful(kuna(&["bsim", "info", path.to_str().unwrap()]));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains('\u{1b}') && !stdout.contains('\u{7}'), "{stdout:?}");
    assert!(stdout.contains("evil\\u{1b}]0;title\\u{7}"), "{stdout:?}");
}
