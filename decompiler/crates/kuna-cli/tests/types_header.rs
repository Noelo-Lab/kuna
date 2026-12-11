//! `--types` loads a header's declarations for one run.
//!
//! `fixtures/types_header/curlish.so` is `curlish.c` built with
//! `clang -O2 -c curlish.c -o curlish.o && ld.lld -shared -o curlish.so curlish.o`;
//! `pragma.so` (`pragma.c` over `pragma.h`) is built as the fixtures README says.
use crate::common;
use std::process::Command;
use crate::common::process::Capped;

fn fixture(name: &str) -> String {
    common::repo_root()
        .join("decompiler/crates/kuna-cli/tests/fixtures/types_header")
        .join(name)
        .to_str()
        .unwrap()
        .to_owned()
}

fn decompile(extra: &[&str]) -> (String, String, i32) {
    let image = fixture("curlish.so");
    let mut args = vec!["decompile", image.as_str(), "fetch"];
    args.extend(extra);
    common::run_kuna(&args)
}

#[test]
fn a_header_types_the_calls_into_its_library() {
    let (bare, _, _) = decompile(&[]);
    assert!(bare.contains("curl_easy_setopt(v1,0x2712,a0)"), "{bare}");

    let (c, stderr, code) = decompile(&["--types", &fixture("curl.h")]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    assert!(c.contains("CURL *h;"), "{c}");
    assert!(c.contains("curl_easy_setopt(h,CURLOPT_URL,a0)"), "{c}");
    assert!(c.contains("curl_easy_setopt(h,CURLOPT_TIMEOUT,0x1e)"), "{c}");
}

#[test]
fn a_directory_and_a_second_header_combine() {
    let (c, stderr, code) = decompile(&["--types", &fixture("dir"), "--types", &fixture("app.h")]);
    assert_eq!(code, 0, "{stderr}");
    assert!(c.contains("int fetch(char *url)"), "{c}");
    assert!(c.contains("curl_easy_setopt(h,CURLOPT_URL,url)"), "{c}");
    assert!(c.contains("return curl_easy_setopt(h,CURLOPT_TIMEOUT,0x1e)"), "{c}");
}

#[test]
fn a_bad_declaration_is_reported_and_the_rest_apply() {
    for surface in [&["--assert-strict"][..], &["--assert-strict", "--json"][..]] {
        let mut args = vec!["--types".to_string(), fixture("bad.h")];
        args.extend(surface.iter().map(|s| s.to_string()));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let (out, stderr, code) = decompile(&args);
        assert_eq!(code, 0, "{stderr}");
        assert!(out.contains("curl_easy_setopt(h,CURLOPT_URL,a0)"), "{out}");
        let warnings: Vec<&str> = stderr.lines().collect();
        assert_eq!(warnings.len(), 1, "{stderr}");
        assert!(
            warnings[0].contains("bad.h:4: CURL_EXTERN CURL *curl_easy_init(void): rejected:"),
            "{stderr}"
        );
    }
    let (json, _, _) = decompile(&["--types", &fixture("bad.h"), "--json"]);
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let rows = doc["assertions"].as_array().unwrap();
    let status: Vec<&str> = rows.iter().map(|r| r["status"].as_str().unwrap()).collect();
    assert_eq!(status, ["applied", "applied", "rejected", "applied"]);
    assert_eq!(rows[2]["kind"], "prototype");
}

fn item_value(header: &str, extra: &[&str]) -> (String, String, i32) {
    let image = fixture("items.so");
    let header = fixture(header);
    let mut args = vec!["decompile", image.as_str(), "item_value", "--types", header.as_str()];
    args.extend(extra);
    common::run_kuna(&args)
}

#[test]
fn a_forward_tag_is_acknowledged_and_stays_incomplete() {
    let (json, stderr, code) = item_value("opaque.h", &["--json", "--assert-strict"]);
    assert_eq!(code, 0, "{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let rows: Vec<(&str, &str)> = doc["assertions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["directive"].as_str().unwrap(), r["status"].as_str().unwrap()))
        .collect();
    assert_eq!(rows.len(), 3, "{rows:?}");
    for (row, (line, decl)) in rows.iter().zip([
        ("2", "struct Item"),
        ("3", "union Cell"),
        ("4", "unsigned item_value(struct Item *p)"),
    ]) {
        assert!(row.0.ends_with(&format!("opaque.h:{line}: {decl}")), "{rows:?}");
        assert_eq!(row.1, "applied", "{rows:?}");
    }
    let c = doc["functions"][0]["code"].as_str().unwrap();
    assert!(c.contains("item_value(Item *p)"), "{c}");
    assert!(!c.contains("p->"), "{c}");
}

#[test]
fn a_forward_tag_then_its_definition_gives_the_layout() {
    let (c, stderr, code) = item_value("forward.h", &["--assert-strict"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    assert!(c.contains("return p->value;"), "{c}");
}

#[test]
fn a_record_keeps_the_layout_its_alignment_and_packing_state() {
    let image = fixture("layout.so");
    let header = fixture("layout.h");
    let (c, stderr, code) = common::run_kuna(&["decompile-all", &image, "--types", &header, "--assert-strict"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    assert!(c.contains("return p->value;"), "{c}");
    assert!(c.contains("return w->len;"), "{c}");
}

#[test]
fn a_pragma_pack_and_a_zero_length_array_lay_records_out() {
    let image = fixture("pragma.so");
    let header = fixture("pragma.h");
    let mut runs = vec![vec!["--types", header.as_str()]];
    if Command::new("cc").arg("--version").capped_output().is_ok_and(|o| o.status.success()) {
        runs.push(vec!["--types", header.as_str(), "--types-cpp", "cc"]);
    }
    for extra in runs {
        let mut args = vec!["decompile-all", image.as_str(), "--assert-strict"];
        args.extend(extra.iter().copied());
        let (c, stderr, code) = common::run_kuna(&args);
        assert_eq!(code, 0, "{extra:?}: {stderr}");
        assert!(stderr.is_empty(), "{extra:?}: {stderr}");
        assert!(c.contains("return h->port;"), "{extra:?}: {c}");
        assert!(c.contains("return p->b;"), "{extra:?}: {c}");
        assert!(c.contains("return m->data[i];"), "{extra:?}: {c}");
    }
}

#[test]
fn a_pack_assertion_lays_out_and_one_without_a_reading_is_rejected() {
    let image = fixture("pragma.so");
    let (json, stderr, code) = common::run_kuna(&[
        "decompile",
        image.as_str(),
        "hdr_port",
        "--json",
        "--assert",
        r#"typedef _Pragma("pack(push, 1)") struct Hdr { unsigned char kind; unsigned int len; unsigned short port; } Hdr;"#,
        "--assert",
        r#"typedef _Pragma("pack(2)") struct Wide { char a; int b __attribute__((aligned(8))); } Wide;"#,
        "--assert",
        r#"typedef _Pragma("pack(pop)") struct Popped { char a; int b; } Popped;"#,
        "--assert",
        "prototype hdr_port unsigned hdr_port(Hdr *h)",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let rows = doc["assertions"].as_array().unwrap();
    let status: Vec<&str> = rows.iter().map(|r| r["status"].as_str().unwrap()).collect();
    assert_eq!(status, ["applied", "rejected", "rejected", "applied"], "{json}");
    assert!(rows[1]["detail"].as_str().unwrap().contains("MSVC keeps it"), "{json}");
    assert!(rows[2]["detail"].as_str().unwrap().contains("pack stack"), "{json}");
    let c = doc["functions"][0]["code"].as_str().unwrap();
    assert!(c.contains("return h->port;"), "{c}");
}

#[test]
fn a_record_gcc_and_clang_lay_out_differently_is_rejected_with_the_reason() {
    let image = fixture("pragma.so");
    let header = fixture("pragma_open.h");
    let mut runs = vec![vec!["--types", header.as_str()]];
    if Command::new("cc").arg("--version").capped_output().is_ok_and(|o| o.status.success()) {
        runs.push(vec!["--types", header.as_str(), "--types-cpp", "cc"]);
    }
    for extra in runs {
        let mut args = vec!["decompile", image.as_str(), "hdr_port", "--json"];
        args.extend(extra.iter().copied());
        let (json, stderr, code) = common::run_kuna(&args);
        assert_eq!(code, 0, "{extra:?}: {stderr}");
        let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
        let rows = doc["assertions"].as_array().unwrap();
        let got: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r["status"].as_str().unwrap(), r["detail"].as_str().unwrap_or_default()))
            .collect();
        assert_eq!(got.len(), 4, "{extra:?}: {json}");
        assert_eq!(got[0].0, "rejected", "{extra:?}: {json}");
        assert!(got[0].1.contains("Clang expands the macro in #pragma pack(push, PACKVAL)"), "{extra:?}: {json}");
        assert_eq!(got[1].0, "rejected", "{extra:?}: {json}");
        assert!(got[1].1.contains("GCC and Clang read #pragma pack(push, 2, nm) differently"), "{extra:?}: {json}");
        assert_eq!(got[2].0, "rejected", "{extra:?}: {json}");
        assert!(got[2].1.contains("bitfields under #pragma pack"), "{extra:?}: {json}");
        assert_eq!(got[3].0, "applied", "{extra:?}: {json}");
    }
}

#[test]
fn an_assertion_outranks_the_header() {
    let (c, stderr, code) = decompile(&[
        "--assert",
        "prototype curl_easy_setopt long curl_easy_setopt(void *handle,int option,long value)",
        "--types",
        &fixture("curl.h"),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(c.contains("curl_easy_setopt(handle,0x2712,a0)"), "{c}");
}

#[test]
fn the_whole_binary_surface_takes_the_header() {
    let image = fixture("curlish.so");
    let header = fixture("curl.h");
    let (c, stderr, code) = common::run_kuna(&["decompile-all", &image, "--types", &header]);
    assert_eq!(code, 0, "{stderr}");
    assert!(c.contains("curl_easy_setopt(h,CURLOPT_URL,a0)"), "{c}");
    assert!(c.contains("int curl_easy_setopt(CURL *h,CURLoption opt,...)"), "{c}");
}

#[test]
fn the_preprocessor_runs_only_when_asked() {
    let header = fixture("macro.h");
    let (c, stderr, code) = decompile(&["--types", &header]);
    assert_eq!(code, 0, "{stderr}");
    assert!(c.contains("curl_easy_setopt(v1,0x2712,a0)"), "{c}");
    assert_eq!(stderr.lines().filter(|l| l.contains("macro.h:")).count(), 3, "{stderr}");

    if !Command::new("cc").arg("--version").capped_output().is_ok_and(|o| o.status.success()) {
        eprintln!("cc unavailable; skipping the --types-cpp half");
        return;
    }
    let (c, stderr, code) = decompile(&["--types", &header, "--types-cpp", "cc"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    assert!(c.contains("curl_easy_setopt(handle,CURLOPT_URL,a0)"), "{c}");
}

#[test]
fn unusable_inputs_are_usage_errors() {
    let missing = fixture("absent.h");
    let (_, stderr, code) = decompile(&["--types", &missing]);
    assert_ne!(code, 0);
    assert!(stderr.contains("--types") && stderr.contains("absent.h"), "{stderr}");

    let (_, stderr, code) = decompile(&["--types-cpp", "cc"]);
    assert_ne!(code, 0);
    assert!(stderr.contains("--types-cpp needs a --types"), "{stderr}");

    let (_, stderr, code) =
        decompile(&["--types", &fixture("curl.h"), "--types-cpp", "kuna-no-such-preprocessor"]);
    assert_ne!(code, 0);
    assert!(stderr.contains("--types-cpp"), "{stderr}");
}
