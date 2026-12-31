use super::*;

use kuna_decomp::decompile_drive::{GlobalInfo, VarInfo};

fn tok(line: usize, col: usize, kind: TokenKind, color: SyntaxHighlight, text: &str) -> CodeToken {
    CodeToken {
        line,
        col,
        len: text.encode_utf16().count(),
        kind,
        color,
        text: text.into(),
        address: None,
        callee: None,
        var: None,
        decl: None,
        type_text: None,
    }
}

const CODE: &str = "int f(int x)\n{\n  puts(\"hi\");\n  return x + dat_4010;\n}";

/// `CODE`'s map as the printer captures it.
fn mapped() -> Vec<CodeToken> {
    use SyntaxHighlight as C;
    use TokenKind as K;
    vec![
        CodeToken { decl: Some("return"), type_text: Some("int".into()), ..tok(1, 0, K::Type, C::TypeColor, "int") },
        CodeToken { decl: Some("function"), ..tok(1, 4, K::FuncName, C::FuncnameColor, "f") },
        tok(1, 5, K::Syntax, C::NoColor, "("),
        CodeToken { decl: Some("param"), type_text: Some("int".into()), ..tok(1, 6, K::Type, C::TypeColor, "int") },
        CodeToken { decl: Some("param"), var: Some(0), ..tok(1, 10, K::Variable, C::ParamColor, "x") },
        tok(1, 11, K::Syntax, C::NoColor, ")"),
        tok(2, 0, K::Syntax, C::NoColor, "{"),
        CodeToken { address: Some(0x401004), callee: Some(0x401200), ..tok(3, 2, K::FuncName, C::FuncnameColor, "puts") },
        tok(3, 6, K::Syntax, C::NoColor, "("),
        CodeToken { address: Some(0x401004), ..tok(3, 7, K::Value, C::ConstColor, "\"hi\"") },
        tok(3, 11, K::Syntax, C::NoColor, ")"),
        tok(3, 12, K::Syntax, C::NoColor, ";"),
        CodeToken { address: Some(0x40100c), ..tok(4, 2, K::Op, C::KeywordColor, "return") },
        CodeToken { address: Some(0x401008), var: Some(0), ..tok(4, 9, K::Variable, C::ParamColor, "x") },
        CodeToken { address: Some(0x401008), ..tok(4, 11, K::Op, C::NoColor, "+") },
        CodeToken { address: Some(0x401008), ..tok(4, 13, K::Variable, C::SpecialColor, "dat_4010") },
        tok(4, 21, K::Syntax, C::NoColor, ";"),
        tok(5, 0, K::Syntax, C::NoColor, "}"),
    ]
}

fn function(tokens: Vec<CodeToken>) -> FuncResult {
    let token_globals = vec![None; tokens.len()];
    FuncResult {
        name: "f".into(),
        address: 0x401000,
        byte_address: 0x401000,
        size: 16,
        code: Some(CODE.into()),
        error: None,
        proto: None,
        emitted_c_name: None,
        call_declarations: Vec::new(),
        registers: Vec::new(),
        callwide_prototypes: Vec::new(),
        variables: vec![VarInfo {
            name: "x".into(),
            type_name: "int".into(),
            stack_offset: None,
            size: 4,
            is_param: true,
            arg_index: Some(0),
            line_numbers: vec![1, 4],
            addresses: vec![0x401008],
            split_piece: false,
        }],
        types: Vec::new(),
        android_calls: None,
        stack_objects: Vec::new(),
        globals: vec![GlobalInfo {
            address: 0x4010,
            name: "dat_4010".into(),
            declaration: "int dat_4010".into(),
            size: 4,
            unknown: false,
            direct: true,
            aggregate: false,
            elem: false,
            integer: true,
            read_as: Vec::new(),
        }],
        field_calls: Vec::new(),
        viewed_records: Vec::new(),
        line_mappings: Vec::new(),
        aliases: Vec::new(),
        object_location: None,
        callee_hints: Vec::new(),
        ranges: Vec::new(),
        flow: None,
        synth: None,
        pointerargs: None,
        stdarg: false,
        input_locked: None,
        warnings: Vec::new(),
        detail: Some(Box::new(FuncDetail { tokens, token_globals, ..Default::default() })),
    }
}

fn rendered(f: &FuncResult, variables: bool) -> serde_json::Value {
    let fields = fields(f, variables);
    serde_json::from_str(&crate::jsonfmt::dumps_compact(&Json::Object(fields.to_vec()))).unwrap()
}

#[test]
fn the_token_texts_concatenate_to_the_code() {
    let doc = rendered(&function(mapped()), true);
    assert_eq!(doc["tokens_error"], serde_json::Value::Null);
    let tokens = doc["tokens"].as_array().unwrap();
    let text: String = tokens.iter().map(|t| t["text"].as_str().unwrap()).collect();
    assert_eq!(text, CODE);
    let kinds: Vec<&str> = tokens.iter().map(|t| t["kind"].as_str().unwrap()).collect();
    assert_eq!(&kinds[..8], ["type", "whitespace", "function", "punctuation", "type", "whitespace", "parameter", "punctuation"]);
    assert_eq!(&kinds[8..12], ["newline", "punctuation", "newline", "whitespace"]);
    let by_text = |text: &str| tokens.iter().find(|t| t["text"] == text).unwrap();
    assert_eq!(by_text("f")["function"], 0x401000, "the prototype names the record's own entry");
    assert_eq!(by_text("f")["decl"], "function");
    assert_eq!(by_text("puts")["function"], 0x401200);
    assert_eq!(by_text("puts")["function_hex"], "0x401200");
    assert_eq!(by_text("puts")["address_hex"], "0x401004");
    assert_eq!(by_text("puts")["address"], 0x401004);
    assert_eq!(by_text("\"hi\"")["kind"], "string");
    assert_eq!(by_text("return")["kind"], "keyword");
    assert_eq!(by_text("+")["kind"], "operator");
    assert_eq!(by_text("dat_4010")["kind"], "global");
    assert_eq!(by_text("dat_4010")["global"], 0x4010);
    assert_eq!(by_text("dat_4010")["global_hex"], "0x4010");
    let uses: Vec<_> = tokens.iter().filter(|t| t["text"] == "x").collect();
    assert!(uses.iter().all(|t| t["variable"] == 0 && t["kind"] == "parameter"), "{uses:?}");
    assert_eq!(uses[0]["decl"], "param");
    assert!(tokens.iter().filter(|t| t["kind"] == "whitespace").all(|t| t["text"].as_str().unwrap().trim().is_empty()));
    assert_eq!(tokens.iter().filter(|t| t["kind"] == "newline").count(), CODE.matches('\n').count());
}

#[test]
fn a_record_without_its_variables_names_no_variable_row() {
    let doc = rendered(&function(mapped()), false);
    assert!(doc["tokens"].as_array().unwrap().iter().all(|t| t.get("variable").is_none()));
}

#[test]
fn a_map_that_misses_text_is_withdrawn_with_the_reason() {
    let mut dropped = mapped();
    dropped.remove(14);
    let doc = rendered(&function(dropped), true);
    assert_eq!(doc["tokens"], serde_json::Value::Null);
    assert_eq!(doc["tokens_error"], "line 4 col 11 is not covered by a token");

    let mut moved = mapped();
    moved[15].col -= 1;
    let doc = rendered(&function(moved), true);
    assert_eq!(doc["tokens_error"], "token \"dat_4010\" at 4:12 is not in the code");

    let mut stray = mapped();
    stray.push(tok(9, 0, TokenKind::Syntax, SyntaxHighlight::NoColor, "}"));
    let doc = rendered(&function(stray), true);
    assert!(doc["tokens_error"].as_str().unwrap().contains("outside the code"), "{doc}");

    let mut f = function(mapped());
    f.detail.as_mut().unwrap().tokens_error = Some("global type casts are not in the token map".into());
    assert_eq!(rendered(&f, true)["tokens_error"], "global type casts are not in the token map");
    f.detail = None;
    assert_eq!(rendered(&f, true)["tokens_error"], "no token map for this record");
}

#[test]
fn a_failed_record_has_neither_tokens_nor_a_token_error() {
    let f = FuncResult { code: None, error: Some("boom".into()), ..function(mapped()) };
    let doc = rendered(&f, true);
    assert_eq!(doc["tokens"], serde_json::Value::Null);
    assert_eq!(doc["tokens_error"], serde_json::Value::Null);
}

#[test]
fn string_literals_take_their_quotes_and_prefix() {
    for text in ["\"\"", "\"a b\"", "L\"wide\"", "u8\"x\"", "b\"bytes\""] {
        assert!(is_string_literal(text), "{text}");
    }
    for text in ["'a'", "0x10", "\"", "abc\"x\"", "NULL"] {
        assert!(!is_string_literal(text), "{text}");
    }
}

#[test]
fn syntax_runs_take_the_kind_of_what_they_spell() {
    for (text, expected) in [
        (";", "punctuation"),
        ("...", "punctuation"),
        ("}).to", "punctuation"),
        ("++", "operator"),
        (")(void *,int)", "type"),
        (")[16]", "type"),
        ("_4_12_", "field"),
        ("_4_", "punctuation"),
        ("__x_", "punctuation"),
    ] {
        assert_eq!(syntax_kind(text), expected, "{text:?}");
    }
    let comma = tok(1, 0, TokenKind::Op, SyntaxHighlight::NoColor, ",");
    assert_eq!(kind(&comma, false, false), "punctuation");
    let label = tok(1, 0, TokenKind::Label, SyntaxHighlight::NoColor, "label_401020");
    assert_eq!(kind(&label, false, false), "label");
}

/// `NULL`, `true`, `nil` and enum values reach the map as variable tokens,
/// as upstream tags them; they are constants. A variable named like one is not.
#[test]
fn constants_the_printer_tags_as_variables_are_constants() {
    use SyntaxHighlight as C;
    for (text, color) in [("NULL", C::VarColor), ("true", C::ConstColor), ("nil", C::ConstColor), ("RED", C::ConstColor)] {
        assert_eq!(kind(&tok(1, 0, TokenKind::Variable, color, text), false, false), "constant", "{text}");
    }
    let row = CodeToken { var: Some(0), ..tok(1, 0, TokenKind::Variable, C::VarColor, "NULL") };
    assert_eq!(kind(&row, false, false), "variable");
    assert_eq!(kind(&tok(1, 0, TokenKind::Variable, C::VarColor, "NULL"), true, false), "global");
}

/// The printer colours most parameters as locals: a variable token is a
/// parameter when the prototype declares it, its `variables` row is one, or,
/// with no row, it spells a name the prototype declares.
#[test]
fn a_parameter_coloured_as_a_local_is_a_parameter() {
    let mut tokens = mapped();
    for t in tokens.iter_mut().filter(|t| t.text == "x") {
        t.color = SyntaxHighlight::VarColor;
    }
    let doc = rendered(&function(tokens.clone()), true);
    let uses: Vec<_> = doc["tokens"].as_array().unwrap().iter().filter(|t| t["text"] == "x").cloned().collect();
    assert!(uses.iter().all(|t| t["kind"] == "parameter"), "{uses:?}");
    // No row (`--omit variables`, or a row under another name): the prototype decides.
    for t in tokens.iter_mut() {
        t.var = None;
    }
    let doc = rendered(&function(tokens.clone()), false);
    let uses: Vec<_> = doc["tokens"].as_array().unwrap().iter().filter(|t| t["text"] == "x").cloned().collect();
    assert!(uses.iter().all(|t| t["kind"] == "parameter"), "{uses:?}");
    // A local's row keeps it a local.
    let mut f = function(tokens);
    f.variables[0].is_param = false;
    for t in f.detail.as_mut().unwrap().tokens.iter_mut().filter(|t| t.text == "x") {
        t.decl = None;
        t.var = Some(0);
    }
    let doc = rendered(&f, true);
    assert!(doc["tokens"].as_array().unwrap().iter().filter(|t| t["text"] == "x").all(|t| t["kind"] == "variable"));
}
