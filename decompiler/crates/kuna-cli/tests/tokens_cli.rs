//! `--tokens`: each `--json` record's `code` as typed tokens whose texts
//! concatenate to it exactly, with the instruction, function, variable and
//! global each one names, and nothing else in the document changed.

use crate::common;

use object::write::{Object, Symbol, SymbolSection};
use object::{Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind, SymbolScope};
use serde_json::Value;

fn run(args: &[&str]) -> Value {
    let specs = common::repo_root().join("specs");
    let mut argv = args.to_vec();
    argv.extend_from_slice(&["--sleighpath", specs.to_str().unwrap()]);
    let (stdout, stderr, code) = common::run_kuna(&argv);
    assert_eq!(code, 0, "kuna {args:?}:\n{stderr}");
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("kuna {args:?} printed no JSON ({e}):\n{stdout}"))
}

fn tokens(record: &Value) -> &Vec<Value> {
    record["tokens"].as_array().unwrap_or_else(|| panic!("no tokens: {record}"))
}

/// Every record with code carries tokens that rebuild it; a failed one has none.
fn assert_rebuilds(doc: &Value) {
    for record in doc["functions"].as_array().unwrap() {
        if record["code"].is_null() {
            assert!(record["tokens"].is_null() && record["tokens_error"].is_null(), "{record}");
            continue;
        }
        assert!(record["tokens_error"].is_null(), "{}: {}", record["name"], record["tokens_error"]);
        let text: String = tokens(record).iter().map(|t| t["text"].as_str().unwrap()).collect();
        assert_eq!(text, record["code"].as_str().unwrap(), "{}", record["name"]);
    }
}

/// The document less the two keys `--tokens` adds to each record.
fn without_tokens(mut doc: Value) -> Value {
    for record in doc["functions"].as_array_mut().unwrap() {
        let record = record.as_object_mut().unwrap();
        assert!(record.remove("tokens").is_some() && record.remove("tokens_error").is_some());
    }
    doc
}

#[test]
fn a_function_reads_as_tokens_that_name_what_they_refer_to() {
    let bin = common::fixture("fauxware");
    let doc = run(&["decompile", &bin, "main", "--json", "--tokens"]);
    assert_rebuilds(&doc);
    assert!(doc.get("omitted").is_none(), "--tokens omits nothing");
    let record = &doc["functions"][0];
    let tokens = tokens(record);
    let find = |text: &str| tokens.iter().find(|t| t["text"] == text).unwrap_or_else(|| panic!("no {text:?}"));

    assert_eq!(find("main")["kind"], "function");
    assert_eq!(find("main")["decl"], "function");
    assert_eq!(find("main")["function"], record["address"]);
    let inventory = run(&["functions", &bin, "--json"]);
    let address_of = |name: &str| {
        inventory["functions"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap()["address"].clone()
    };
    let call = find("authenticate");
    assert_eq!(call["kind"], "function");
    assert_eq!(call["function"], address_of("authenticate"));
    assert!(call["address"].is_u64(), "a call names the instruction it came from: {call}");

    assert_eq!(find("\"Username: \"")["kind"], "string");
    assert_eq!(find("if")["kind"], "keyword");
    assert_eq!(find("return")["kind"], "keyword");
    assert_eq!(find("int")["kind"], "type");
    assert_eq!(find("// no-return")["kind"], "comment");
    assert_eq!(find("=")["kind"], "operator");
    assert_eq!(find(";")["kind"], "punctuation");
    assert!(tokens.iter().any(|t| t["kind"] == "constant" && t["text"] == "8"));
    let lines = record["code"].as_str().unwrap().matches('\n').count();
    assert_eq!(tokens.iter().filter(|t| t["kind"] == "newline").count(), lines);
    assert!(tokens.iter().all(|t| t["kind"] != "newline" || t["text"] == "\n"));
    assert!(tokens.iter().filter(|t| t["kind"] == "whitespace").all(|t| t["text"].as_str().unwrap().bytes().all(|b| b == b' ')));

    // A variable token's `variable` is its row in `variables`, by name.
    let variables = record["variables"].as_array().unwrap();
    let named: Vec<_> = tokens.iter().filter(|t| t.get("variable").is_some()).collect();
    assert!(named.len() > 5, "{named:?}");
    for t in named {
        let row = &variables[t["variable"].as_u64().unwrap() as usize];
        assert_eq!(row["name"], t["text"], "{t}");
        assert_eq!(t["kind"], "variable");
    }

    // Without the variables there is no row to point at.
    let doc = run(&["decompile", &bin, "main", "--json", "--tokens", "--omit", "variables"]);
    assert_rebuilds(&doc);
    let record = &doc["functions"][0];
    assert!(record["tokens"].as_array().unwrap().iter().all(|t| t.get("variable").is_none()));
}

#[test]
fn a_whole_binary_document_gains_only_the_tokens() {
    let bin = common::fixture("fauxware");
    let plain = run(&["decompile-all", &bin, "--json"]);
    let doc = run(&["decompile-all", &bin, "--json", "--tokens"]);
    assert_rebuilds(&doc);
    assert_eq!(without_tokens(doc.clone()), plain);

    // A pool of workers ships each record's map to the parent intact.
    let serial = run(&["decompile-all", &bin, "--json", "--tokens", "--option", "protoorder", "off"]);
    let pooled = run(&[
        "decompile-all", &bin, "--json", "--tokens", "--option", "protoorder", "off", "--jobs", "2", "--jobs-chunk", "3",
    ]);
    assert_eq!(pooled, serial);
}

#[test]
fn a_goto_and_the_line_it_jumps_to_name_one_label_address() {
    let bin = common::fixture("irreducible_x86_64");
    let doc = run(&["decompile", &bin, "irreducible", "--json", "--tokens"]);
    assert_rebuilds(&doc);
    let record = &doc["functions"][0];
    let tokens = tokens(record);
    let labels: Vec<_> = tokens.iter().enumerate().filter(|(_, t)| t["kind"] == "label").collect();
    assert_eq!(labels.len(), 2, "the goto's target and the label line: {labels:?}");
    let (goto, line) = (labels[0], labels[1]);
    assert_eq!(goto.1["text"], line.1["text"]);
    assert!(goto.1["text"].as_str().unwrap().starts_with("label_"), "{goto:?}");
    assert_eq!(goto.1["address"], line.1["address"]);
    let target = goto.1["address"].as_u64().unwrap();
    assert!(goto.1["text"].as_str().unwrap().ends_with(&format!("{target:x}")), "the label names its address: {goto:?}");
    let previous = tokens[..goto.0].iter().rev().find(|t| t["kind"] != "whitespace").unwrap();
    assert_eq!(previous["text"], "goto");
    assert_eq!(tokens[line.0 + 1]["text"], ":");
    assert_eq!(tokens[line.0 - 1]["kind"], "newline", "the label line starts at column 0");
    let ranges = record["ranges"].as_array().unwrap();
    assert!(
        ranges.iter().any(|r| (r["start"].as_u64().unwrap()..r["end"].as_u64().unwrap()).contains(&target)),
        "the label's address is in the function's code: {target:#x} {ranges:?}"
    );
}

#[test]
fn tokens_need_the_json_document() {
    let bin = common::fixture("fauxware");
    for args in [vec!["decompile", &bin, "main", "--tokens"], vec!["decompile-all", &bin, "--tokens"]] {
        let (_, stderr, code) = common::run_kuna(&args);
        assert_eq!(code, 2, "{args:?}: {stderr}");
        assert!(stderr.contains("--tokens") && stderr.contains("add --json"), "{stderr}");
    }
}

/// `sink(unsigned char *)` and a caller passing it the address of its
/// full-width local: the batch casts that argument after the render.
fn pointer_call_object() -> std::path::PathBuf {
    // sink: xor byte [rdi],1; ret.  change: push rdi; mov rdi,rsp; call sink; pop rax; ret.
    let sink = vec![0x80, 0x37, 1, 0xc3];
    let mut change = vec![0x57, 0x48, 0x89, 0xe7, 0xe8, 0, 0, 0, 0, 0x58, 0xc3];
    let rel = 0i32 - (sink.len() as i32 + 4 + 5);
    change[5..9].copy_from_slice(&rel.to_le_bytes());
    let mut obj = Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
    let section = obj.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
    let mut code = sink.clone();
    code.extend_from_slice(&change);
    obj.append_section_data(section, &code, 1);
    for (name, value, size) in [("sink", 0, sink.len()), ("change", sink.len(), change.len())] {
        obj.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value: value as u64,
            size: size as u64,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(section),
            flags: SymbolFlags::None,
        });
    }
    let path = common::scratch_file("tokens-pointer-call", "o");
    std::fs::write(&path, obj.write().unwrap()).unwrap();
    path
}

#[test]
fn a_cast_the_batch_adds_after_the_render_is_in_the_tokens() {
    let input = pointer_call_object();
    let input = input.to_str().unwrap();
    let assert = ["--assert", "prototype change unsigned long change(unsigned long)"];
    for extra in [&[][..], &["--option", "protoorder", "off", "--jobs", "2", "--jobs-chunk", "1"][..]] {
        let mut args = vec!["decompile-all", input, "--json", "--tokens"];
        args.extend_from_slice(extra);
        if extra.is_empty() {
            args.extend_from_slice(&assert);
        }
        let doc = run(&args);
        assert_rebuilds(&doc);
        let change = doc["functions"].as_array().unwrap().iter().find(|f| f["name"] == "change").unwrap();
        assert!(change["code"].as_str().unwrap().contains("sink((unsigned char *)&"), "{}", change["code"]);
        let texts: Vec<&str> = tokens(change).iter().map(|t| t["text"].as_str().unwrap()).collect();
        let at = texts.iter().position(|&t| t == "unsigned char *").expect("the cast's type is a token");
        assert_eq!(&texts[at - 2..at + 2], ["(", "(", "unsigned char *", ")"]);
        assert_eq!(tokens(change)[at]["kind"], "type");
        assert_eq!(tokens(change)[at + 1]["kind"], "punctuation");
    }
    std::fs::remove_file(input).unwrap();
}
