//! `--tokens`: a record's `code` as a stream of typed tokens whose texts,
//! concatenated, are `code` byte for byte.
//!
//! The non-blank tokens are the record's source map, captured by the printer's
//! markup pass ([`kuna_decomp::kuna_srcmap`]); the spaces and line breaks
//! between them become `whitespace` and `newline` tokens. The stream is checked
//! against `code` as it is built, so a map that no longer matches the text is
//! reported in `tokens_error` and never shipped.

use std::collections::BTreeSet;

use kuna_console::inspect::FuncDetail;
use kuna_console::project::FuncResult;
use kuna_decomp::kuna_srcmap::CodeToken;
use kuna_decomp::prettyprint::{SyntaxHighlight, TokenKind};

use crate::jsonfmt::{address_fields, Json};

/// The record's `tokens` (an array, or `null` for a record with no `code` or
/// no usable map) and `tokens_error` (why a record with `code` has none).
/// `variables` is whether the record carries the `variables` a token's
/// `variable` index points into.
pub(crate) fn fields(f: &FuncResult, variables: bool) -> [(String, Json); 2] {
    let (tokens, error) = match stream(f, variables) {
        Ok(Some(tokens)) => (Json::Array(tokens), Json::Null),
        Ok(None) => (Json::Null, Json::Null),
        Err(error) => (Json::Null, Json::Str(error)),
    };
    [("tokens".into(), tokens), ("tokens_error".into(), error)]
}

/// Walk `code` line by line, emitting each mapped token where it starts and the
/// spaces and breaks around it, and refuse any text the map does not account for.
fn stream(f: &FuncResult, variables: bool) -> Result<Option<Vec<Json>>, String> {
    let Some(code) = f.code.as_deref() else { return Ok(None) };
    let detail = f.detail.as_deref().ok_or("no token map for this record")?;
    if let Some(error) = &detail.tokens_error {
        return Err(error.clone());
    }
    // The names the prototype declares: the printer colours a parameter's
    // uses, and often its declaration, as a local's.
    let params: BTreeSet<&str> = detail
        .tokens
        .iter()
        .filter(|t| t.kind == TokenKind::Variable && t.decl == Some("param"))
        .map(|t| t.text.as_str())
        .collect();
    let mut out = Vec::with_capacity(detail.tokens.len() * 2);
    let mut mapped = detail.tokens.iter().enumerate().peekable();
    for (i, line) in code.split('\n').enumerate() {
        if i > 0 {
            out.push(blank("\n", "newline"));
        }
        let number = i + 1;
        // `col` counts UTF-16 units, as the map does; `byte` indexes `line`.
        let (mut byte, mut col) = (0usize, 0usize);
        while let Some((index, t)) = mapped.next_if(|(_, t)| t.line == number) {
            let gap = t.col.checked_sub(col).ok_or_else(|| {
                format!("token {:?} at {}:{} overlaps the one before it", t.text, t.line, t.col)
            })?;
            let rest = &line[byte..];
            let spaces = rest.bytes().take(gap).take_while(|&b| b == b' ').count();
            if spaces < gap {
                return Err(if spaces == rest.len() {
                    format!("token {:?} at {}:{} is past the end of its line", t.text, t.line, t.col)
                } else {
                    format!("line {number} col {} is not covered by a token", col + spaces)
                });
            }
            if gap > 0 {
                out.push(blank(&rest[..gap], "whitespace"));
            }
            byte += gap;
            col += gap;
            if t.text.is_empty() || !line[byte..].starts_with(&t.text) {
                return Err(format!("token {:?} at {}:{} is not in the code", t.text, t.line, t.col));
            }
            out.push(token_json(f, detail, index, t, variables, &params));
            byte += t.text.len();
            col += t.text.encode_utf16().count();
        }
        let tail = &line[byte..];
        if let Some(spaces) = tail.bytes().position(|b| b != b' ') {
            return Err(format!("line {number} col {} is not covered by a token", col + spaces));
        }
        if !tail.is_empty() {
            out.push(blank(tail, "whitespace"));
        }
    }
    if let Some((_, t)) = mapped.next() {
        return Err(format!("token {:?} at {}:{} is out of order or outside the code", t.text, t.line, t.col));
    }
    Ok(Some(out))
}

fn blank(text: &str, kind: &str) -> Json {
    Json::Object(vec![
        ("text".into(), Json::Str(text.to_string())),
        ("kind".into(), Json::Str(kind.to_string())),
    ])
}

/// One mapped token with what it refers to: the instruction it came from, the
/// function or global it names, its row in `variables`, the declaration it
/// sits in, and the type it spells or the composite a field belongs to.
fn token_json(
    f: &FuncResult,
    detail: &FuncDetail,
    index: usize,
    t: &CodeToken,
    variables: bool,
    params: &BTreeSet<&str>,
) -> Json {
    let global = detail
        .token_globals
        .get(index)
        .copied()
        .flatten()
        .and_then(|g| detail.globals.get(g))
        .map(|g| g.address)
        .or_else(|| {
            // A global the body names by address (`dat_<hex>`) is the record's own.
            (t.kind == TokenKind::Variable && t.var.is_none() && t.decl.is_none())
                .then(|| f.globals.iter().find(|g| g.name == t.text).map(|g| g.address))
                .flatten()
        });
    let function = t.callee.or_else(|| (t.decl == Some("function")).then_some(f.address));
    let parameter = t.decl == Some("param")
        || match t.var {
            Some(row) => f.variables.get(row).is_some_and(|v| v.is_param),
            None => params.contains(t.text.as_str()),
        };
    let mut record = vec![
        ("text".into(), Json::Str(t.text.clone())),
        ("kind".into(), Json::Str(kind(t, global.is_some(), parameter).to_string())),
    ];
    if let Some(address) = t.address {
        record.extend(address_fields("address", "_hex", Some(address)));
    }
    if let Some(function) = function {
        record.extend(address_fields("function", "_hex", Some(function)));
    }
    if let Some(var) = t.var.filter(|_| variables) {
        record.push(("variable".into(), Json::Number(var.to_string())));
    }
    if let Some(global) = global {
        record.extend(address_fields("global", "_hex", Some(global)));
    }
    if let Some(decl) = t.decl {
        record.push(("decl".into(), Json::Str(decl.to_string())));
    }
    if let Some(type_text) = &t.type_text {
        record.push(("type".into(), Json::Str(type_text.clone())));
    }
    Json::Object(record)
}

/// A mapped token's `kind`, from the printer call that produced it and the
/// highlight class it gave the text. `global` is whether it names global data,
/// `parameter` whether a variable token names one of the function's parameters.
fn kind(t: &CodeToken, global: bool, parameter: bool) -> &'static str {
    use SyntaxHighlight as C;
    use TokenKind as K;
    match (t.kind, t.color) {
        (K::Comment, _) | (_, C::CommentColor) => "comment",
        (K::Label, _) => "label",
        (K::Type, _) | (_, C::TypeColor) => "type",
        (K::Field, _) => "field",
        (K::FuncName, _) | (_, C::FuncnameColor) => "function",
        (_, C::KeywordColor) => "keyword",
        (K::Variable, _) if global => "global",
        // The printer tags `true`, an enum value, Go's `nil` and C's `NULL` as
        // variables, as upstream does; they name no variable.
        (K::Variable, C::ConstColor) => "constant",
        (K::Variable, C::VarColor) if t.var.is_none() && t.text == "NULL" => "constant",
        (K::Variable, C::ParamColor) => "parameter",
        (K::Variable, _) if parameter => "parameter",
        (K::Variable, C::GlobalColor) => "global",
        (K::Variable, _) => "variable",
        (K::Value, _) | (_, C::ConstColor) if is_string_literal(&t.text) => "string",
        (K::Value, _) | (_, C::ConstColor) => "constant",
        // A call's argument separator is the call's op, as upstream tags it.
        (K::Op, _) if t.text == "," => "punctuation",
        (K::Op, _) => "operator",
        (K::Syntax, _) => syntax_kind(&t.text),
    }
}

/// An uncoloured syntax run: punctuation, except a run of operator characters
/// (`++`), the part of a declarator after its name (`)(void *,int)`, `)[16]`),
/// which spells the declared type, and a piece of a variable (`_4_12_`, the
/// bytes at offset 4 of size 12).
fn syntax_kind(text: &str) -> &'static str {
    let piece = |s: &str| {
        s.strip_prefix('_').and_then(|s| s.strip_suffix('_')).and_then(|s| s.split_once('_')).is_some_and(
            |(offset, size)| {
                [offset, size].iter().all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            },
        )
    };
    if text.chars().all(|c| "+-*/%&|^!~<>=?".contains(c)) {
        "operator"
    } else if text.starts_with([')', '[']) && text.contains(|c: char| c.is_ascii_alphanumeric()) {
        "type"
    } else if piece(text) {
        "field"
    } else {
        "punctuation"
    }
}

/// `"..."`, with any C or Rust encoding prefix (`L`, `u8`, `b`, ...).
fn is_string_literal(text: &str) -> bool {
    let body = text.trim_start_matches(|c: char| c.is_ascii_alphanumeric());
    body.len() >= 2 && body.starts_with('"') && body.ends_with('"') && text.len() - body.len() <= 2
}

#[cfg(test)]
mod tests;
