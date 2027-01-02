//! The text syntax of the `--assert` override plane: one directive per line,
//! `@FILE` for a file of them, and the `--define-function` boundary spelling
//! the `function` directive shares. Shared by the `kuna` CLI and the in-browser
//! front-end; the vocabulary and where each directive lands live in
//! [`crate::assertions`].

use crate::assertions::{Body, Directive};

/// One caller-declared function boundary: `START[-END|+SIZE][=NAME]`, `END` exclusive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionSpec {
    pub start: u64,
    pub end: Option<u64>,
    pub name: Option<String>,
}

/// The spellings a declaration may take, which a parse error lists.
const FUNCTION_SPEC_FORMS: &str = "START, START-END (END exclusive; START-START is the one byte \
     at START) or START+SIZE (SIZE decimal, or hex with 0x), then optionally =NAME; addresses are \
     hex with or without 0x";

/// The spellings a `--boundaries` range may take: a declaration with an extent.
const BOUNDARY_SPEC_FORMS: &str = "START-END (END exclusive; START-START is the one byte at START) \
     or START+SIZE (SIZE decimal, or hex with 0x), then optionally =NAME; addresses are hex with or \
     without 0x";

/// How many unparsable lines of an `@FILE` an error lists by line.
const LISTED_BAD_LINES: usize = 10;

/// Parse one `--define-function` value: either a declaration or `@FILE`, whose
/// lines are declarations with blank lines and `#` comments skipped.
///
/// A file is all or nothing: one line that does not parse rejects it before
/// anything is declared, so the error names every such line (up to
/// [`LISTED_BAD_LINES`] of them) and the spellings a line may take.
pub fn parse_function_flag(value: &str) -> Result<Vec<FunctionSpec>, String> {
    let Some(path) = value.strip_prefix('@') else {
        return function_spec(value).map(|spec| vec![spec]).map_err(|why| {
            format!("--define-function {:?}: {why}; a declaration is {FUNCTION_SPEC_FORMS}", value.trim())
        });
    };
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("--define-function @{path}: {e}"))?;
    let lines = text
        .strip_prefix('\u{feff}')
        .unwrap_or(&text)
        .lines()
        .enumerate()
        .map(|(n, line)| (n + 1, line.split('#').next().unwrap_or("").trim()))
        .filter(|(_, line)| !line.is_empty());
    all_or_nothing(&format!("--define-function @{path}"), path, "declaration", FUNCTION_SPEC_FORMS, lines, function_spec)
}

/// (kuna, issue #1971) Parse one `--boundaries` range: a declaration that must
/// state its extent, since the range is the whole function.
pub fn parse_boundary_spec(spec: &str) -> Result<FunctionSpec, String> {
    boundary_spec(spec).map_err(|why| {
        format!("--boundaries {:?}: {why}; a range is {BOUNDARY_SPEC_FORMS}", spec.trim())
    })
}

/// (kuna, issue #1971) Parse the entries of a `--boundaries @FILE` (`source` is
/// the file as the caller named it), each `(line number, text)` with comments
/// already removed. All or nothing, as a `--define-function` file is.
pub fn parse_boundary_lines<'a>(
    source: &str,
    entries: impl Iterator<Item = (usize, &'a str)>,
) -> Result<Vec<FunctionSpec>, String> {
    all_or_nothing(&format!("--boundaries @{source}"), source, "range", BOUNDARY_SPEC_FORMS, entries, boundary_spec)
}

fn boundary_spec(spec: &str) -> Result<FunctionSpec, String> {
    let parsed = function_spec(spec)?;
    if parsed.end.is_none() {
        return Err("names no end".into());
    }
    Ok(parsed)
}

/// Parse every entry of a file with `parse`, or reject the whole file naming
/// each line that does not parse (the first [`LISTED_BAD_LINES`]) and `forms`.
fn all_or_nothing<'a>(
    what: &str,
    source: &str,
    noun: &str,
    forms: &str,
    entries: impl Iterator<Item = (usize, &'a str)>,
    parse: impl Fn(&str) -> Result<FunctionSpec, String>,
) -> Result<Vec<FunctionSpec>, String> {
    let mut out = Vec::new();
    let mut bad = Vec::new();
    let mut lines = 0usize;
    for (n, line) in entries {
        lines += 1;
        match parse(line) {
            Ok(spec) => out.push(spec),
            Err(why) => bad.push(format!("  {source}:{n}: {line:?}: {why}")),
        }
    }
    if bad.is_empty() {
        return Ok(out);
    }
    let count = bad.len();
    let mut msg = format!(
        "{what}: {count} of {lines} {noun}{} {} not parse, so none was applied:",
        if lines == 1 { "" } else { "s" },
        if count == 1 { "does" } else { "do" }
    );
    for line in bad.iter().take(LISTED_BAD_LINES) {
        msg.push('\n');
        msg.push_str(line);
    }
    if count > LISTED_BAD_LINES {
        msg.push_str(&format!("\n  ... and {} more", count - LISTED_BAD_LINES));
    }
    msg.push_str(&format!("\neach line is {forms}"));
    Err(msg)
}

/// Parse `START[-END|+SIZE][=NAME]`, hex with or without a `0x` prefix.
pub fn parse_function_spec(spec: &str) -> Result<FunctionSpec, String> {
    function_spec(spec).map_err(|why| format!("--define-function {:?}: {why}", spec.trim()))
}

/// [`parse_function_spec`], whose error is the reason alone.
///
/// (kuna, issue #1971) `START-START` is the one byte at `START`: the engine has
/// no empty extent, so the empty range has no other reading, and a boundaries
/// file exported from a loader table can list a one-byte function that way.
/// `START+SIZE` states the extent as a byte count.
fn function_spec(spec: &str) -> Result<FunctionSpec, String> {
    let spec = spec.trim();
    let (range, name) = match spec.split_once('=') {
        Some((range, name)) if !name.trim().is_empty() => (range.trim(), Some(name.trim())),
        Some((range, _)) => (range.trim(), None),
        None => (spec, None),
    };
    let (start, tail) = match range.split_once('+') {
        Some((start, size)) if !start.trim().is_empty() && !size.trim().is_empty() => {
            (start.trim(), Some((size.trim(), true)))
        }
        // Split on the LAST '-': a range separator can never be the first
        // character of a hex literal, but `0x-` cannot occur either, so the last
        // one is the separator whenever there is a non-empty tail after it.
        _ => match range.rsplit_once('-') {
            Some((start, end)) if !start.trim().is_empty() && !end.trim().is_empty() => {
                (start.trim(), Some((end.trim(), false)))
            }
            _ => (range, None),
        },
    };
    let start = parse_vma(start).ok_or_else(|| not_hex(start))?;
    let end = match tail {
        None => None,
        Some((size, true)) => {
            let bytes = parse_size(size)
                .ok_or_else(|| format!("{size:?} is not a size (decimal, or hex with 0x)"))?;
            if bytes == 0 {
                return Err("SIZE must be at least 1".into());
            }
            Some(start.checked_add(bytes).ok_or("START+SIZE runs past the address space")?)
        }
        Some((end, false)) => {
            let end = parse_vma(end).ok_or_else(|| not_hex(end))?;
            if end < start {
                return Err(format!("end {end:#x} is below start {start:#x}"));
            }
            Some(if end == start {
                start.checked_add(1).ok_or("START-START runs past the address space")?
            } else {
                end
            })
        }
    };
    Ok(FunctionSpec { start, end, name: name.map(str::to_string) })
}

/// Why `tok` is not an address. Two hex words separated by blanks are the
/// `START END` / `START SIZE` columns a table exports, so name the spellings
/// that say each.
fn not_hex(tok: &str) -> String {
    let words: Vec<&str> = tok.split_whitespace().collect();
    if let [a, b] = words[..] {
        if parse_vma(a).is_some() && parse_vma(b).is_some() {
            return format!(
                "{tok:?} is two words; write {a}-{b} if {b} is the exclusive end, or {a}+{b} if it is the size"
            );
        }
    }
    format!("{tok:?} is not a hex address")
}

/// A byte count: decimal unless it carries a `0x` (the `readonly <addr>+<size>`
/// convention).
fn parse_size(tok: &str) -> Option<u64> {
    match tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => tok.parse::<u64>().ok(),
    }
}

/// Parse one `--assert` value: either a directive or `@FILE`.
pub fn parse_directive_flag(value: &str) -> Result<Vec<Directive>, String> {
    let Some(path) = value.strip_prefix('@') else {
        return Ok(vec![parse_directive(value)?]);
    };
    let text = std::fs::read_to_string(path).map_err(|e| format!("--assert @{path}: {e}"))?;
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = strip_comment(line);
        if line.is_empty() {
            continue;
        }
        out.push(parse_directive(line).map_err(|e| format!("{path}:{}: {e}", n + 1))?);
    }
    Ok(out)
}

/// A `#` starts a comment, so an agent can annotate what it worked out.  Only at
/// the start of a token: a `#` inside a `comment` directive's text is text.
fn strip_comment(line: &str) -> &str {
    match line.find(" #") {
        Some(at) => line[..at].trim(),
        None => line.trim().strip_prefix('#').map(|_| "").unwrap_or(line.trim()),
    }
}

/// Split `<func>::<operand>` into its two halves.  Unqualified means "the
/// function under decompile"; a C++ name is split at its LAST `::`, so
/// `ns::cls::fn::v2` qualifies `v2` with `ns::cls::fn`.
fn split_qualifier(tok: &str) -> (Option<String>, String) {
    match tok.rsplit_once("::") {
        Some((func, operand)) if !func.is_empty() && !operand.is_empty() => {
            (Some(func.to_string()), operand.to_string())
        }
        _ => (None, tok.to_string()),
    }
}

/// Normalise a storage operand to the console's machine-address syntax.
///
/// Storage is spelled the way the console spells it — `%RDI`, `[register,0x38,8]`,
/// `[stack,-0x18,8]`, `s0x10` — because that is the grammar the engine parses
/// (`parse_machaddr`).  A bare register NAME is the one spelling an agent will
/// reach for and the one the console rejects outright (`RDI` reads as the space
/// shortcut `R`, "Bad address: R"), so it is rewritten to `%RDI` here: a token
/// that starts with a letter and carries no `0x` cannot be any of the other
/// forms.
pub(crate) fn normalize_storage(tok: &str) -> String {
    let bare_name = tok.starts_with(|c: char| c.is_ascii_alphabetic())
        && !tok.contains("0x")
        && !tok.contains("0X")
        && tok.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if bare_name {
        format!("%{tok}")
    } else {
        tok.to_string()
    }
}

/// A bare or `0x`-prefixed hexadecimal VMA (the `--define-function` convention).
pub(crate) fn parse_vma(tok: &str) -> Option<u64> {
    let tok = tok.trim();
    let body = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")).unwrap_or(tok);
    if body.is_empty() || !body.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(body, 16).ok()
}

/// A memory range: `<addr>+<size>` (canonical) or `<addr> <size>`.  The address
/// is hex with or without `0x`; the size is decimal unless it carries a `0x`.
fn parse_range(rest: &str) -> Option<(u64, i32)> {
    let (addr_tok, size_tok) = match rest.split_once('+') {
        Some((a, b)) => (a, b),
        None => {
            let (a, b) = take_token(rest);
            (a, b)
        }
    };
    let addr = parse_vma(addr_tok)?;
    let size_tok = size_tok.trim();
    if size_tok.is_empty() || size_tok.split_whitespace().count() != 1 {
        return None;
    }
    let size = parse_size(size_tok)?;
    if size == 0 || size > i32::MAX as u64 {
        return None;
    }
    Some((addr, size as i32))
}

/// Split off the leading whitespace-delimited token, returning `(token, rest)`.
fn take_token(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    match s.find(char::is_whitespace) {
        Some(at) => (&s[..at], s[at..].trim_start()),
        None => (s, ""),
    }
}

pub(crate) fn parse_data(rest: &str) -> Result<(Option<&str>, u64, &str), &'static str> {
    let (location, decl) = take_token(rest);
    let (space, addr) = if let Some(explicit) = location.strip_prefix('[') {
        let (space, addr) = explicit
            .strip_suffix(']')
            .and_then(|pair| pair.split_once(','))
            .filter(|(space, _)| {
                !space.is_empty()
                    && space.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
            })
            .ok_or("data needs [space,hex-address]")?;
        (Some(space), addr)
    } else {
        (None, location)
    };
    let addr = parse_vma(addr).ok_or("data needs a hex <addr>")?;
    if decl.is_empty() {
        return Err("data needs a C type declaration naming the symbol");
    }
    Ok((space, addr, decl))
}

pub(crate) fn jump_targets(text: &str) -> Result<(u64, Vec<u64>), String> {
    let mut tokens = text.split_whitespace();
    let site = tokens.next().and_then(parse_vma).ok_or("jumptable needs a hex branch address")?;
    let mut targets = tokens.map(|s| parse_vma(s).ok_or_else(|| format!("invalid jump destination {s:?}")))
        .collect::<Result<Vec<_>, _>>()?;
    if targets.is_empty() {
        return Err("jumptable needs at least one taken destination".into());
    }
    targets.sort_unstable();
    targets.dedup();
    Ok((site, targets))
}

/// Parse one directive line.
pub fn parse_directive(spec: &str) -> Result<Directive, String> {
    let raw = spec.trim().to_string();
    let (keyword, rest) = take_token(&raw);
    // The WHOLE directive is one argument. Unquoted,
    //   --assert prototype main int main(void)
    // hands us just "prototype", `rest` comes back empty, and the old message
    // ("prototype needs <func> then a C declaration") named the CONTENT we wanted while
    // saying nothing about the shape -- so when the spec is a bare keyword, say what is
    // actually wrong and show the fix.
    // This comment used to blame five round-3 testers for writing it unquoted and to
    // claim the type rejection they filed did not exist. Both halves were wrong (#418):
    // their directives were correctly quoted, and `int` really was rejected, because the
    // C-declaration grammar knew only Ghidra's `int4` vocabulary. That is the defect
    // `grammar.rs (CParse::scalar_specifier)` closes; this hint is the unrelated half.
    let bad = |what: &str| {
        if rest.is_empty() && !raw.is_empty() {
            format!(
                "--assert {raw:?}: {what}\n\
                 hint: the whole assertion is ONE argument -- quote it. You probably wrote\n\
                 \x20      --assert {kw} <rest of the declaration>\n\
                 \x20  and the shell split it. Write:\n\
                 \x20      --assert \"{kw} <rest of the declaration>\"\n\
                 \x20  e.g. --assert \"prototype main int main(int argc, char **argv)\"",
                kw = keyword
            )
        } else {
            format!("--assert {raw:?}: {what}")
        }
    };
    let body = match keyword {
        "function" => {
            let decls = parse_function_flag(rest)
                .map_err(|e| format!("--assert {raw:?}: {}", e.trim_start_matches("--define-function ")))?;
            let decl = decls.into_iter().next().ok_or_else(|| bad("missing <start>"))?;
            Body::Function { start: decl.start, end: decl.end, name: decl.name }
        }
        "typedef" => {
            if rest.is_empty() {
                return Err(bad("typedef needs a C declaration"));
            }
            Body::Typedef { decl: rest.to_string() }
        }
        "prototype" => {
            let (func, decl) = take_token(rest);
            if func.is_empty() || decl.is_empty() {
                return Err(bad("prototype needs <func> then a C declaration"));
            }
            Body::Prototype { func: func.to_string(), decl: decl.to_string() }
        }
        "data" => {
            let (space, addr, decl) = parse_data(rest).map_err(bad)?;
            Body::Data { addr, space: space.map(str::to_owned), decl: decl.to_string() }
        }
        "data-name" => {
            let (addr, name) = take_token(rest);
            let addr = parse_vma(addr).ok_or_else(|| bad("data-name needs a hex <addr>"))?;
            let (name, tail) = take_token(name);
            if name.is_empty() || !tail.is_empty() {
                return Err(bad("data-name takes exactly <addr> <name>"));
            }
            Body::DataName { addr, name: name.to_string() }
        }
        "entry-register" => {
            let (func, rest) = take_token(rest);
            let (register, rest) = take_token(rest);
            let (value, tail) = take_token(rest);
            if value.is_empty() || !tail.is_empty() {
                return Err(bad("entry-register takes exactly <func> <register> <value>, with * for every function"));
            }
            let value = parse_size(value)
                .ok_or_else(|| bad("entry-register needs a value of at most 64 bits, decimal or hex with 0x"))?;
            let register = register.strip_prefix('%').unwrap_or(register).to_string();
            Body::EntryRegister { func: func.to_string(), register, value }
        }
        "keeps" => {
            let mut words = rest.split_whitespace();
            let func = words.next().unwrap_or_default().to_string();
            let registers: Vec<String> = words.map(|name| name.strip_prefix('%').unwrap_or(name).to_string()).collect();
            if registers.is_empty() {
                return Err(bad("keeps takes <func> and one or more registers"));
            }
            Body::Keeps { func, registers }
        }
        "import" => {
            let (addr, name) = take_token(rest);
            let addr = parse_vma(addr).ok_or_else(|| bad("import needs a hex <slot>"))?;
            let (name, tail) = take_token(name);
            if name.is_empty() || !tail.is_empty() {
                return Err(bad("import takes exactly <slot> <name>"));
            }
            Body::Import { addr, name: name.to_string() }
        }
        "mmio-mask" => {
            let (addr, rest) = take_token(rest);
            let (size, rest) = take_token(rest);
            let (mask, name) = take_token(rest);
            let invalid = || bad("mmio-mask needs <hex addr> <byte width> <hex mask> <C identifier ending in _Msk>");
            let addr = parse_vma(addr).ok_or_else(invalid)?;
            let size = size.parse::<i32>().ok().filter(|size| matches!(size, 1 | 2 | 4 | 8))
                .ok_or_else(invalid)?;
            let mask = parse_vma(mask).filter(|&mask| mask != 0 && mask <= kuna_base::address::calc_mask(size))
                .ok_or_else(invalid)?;
            if !name.ends_with("_Msk")
                || !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                return Err(invalid());
            }
            Body::MmioMask { addr, size, mask, name: name.to_owned() }
        }
        "param" => {
            let (index, rest) = take_token(rest);
            let (func, index) = split_qualifier(index);
            let index: i32 = index.parse().map_err(|_| bad("param needs a decimal index"))?;
            let (storage, decl) = take_token(rest);
            if storage.is_empty() || decl.is_empty() {
                return Err(bad("param needs <i> <storage> then a C type declaration"));
            }
            Body::Param {
                func,
                index,
                storage: normalize_storage(storage),
                decl: decl.to_string(),
            }
        }
        "return" => {
            let (storage, decl) = take_token(rest);
            let (func, storage) = split_qualifier(storage);
            if storage.is_empty() || decl.is_empty() {
                return Err(bad("return needs <storage> then a C type declaration"));
            }
            Body::Return { func, storage: normalize_storage(&storage), decl: decl.to_string() }
        }
        "comment" => {
            let (addr, text) = take_token(rest);
            let (func, addr) = split_qualifier(addr);
            let addr = parse_vma(&addr).ok_or_else(|| bad("comment needs a hex <addr>"))?;
            if text.is_empty() {
                return Err(bad("comment needs text"));
            }
            Body::Comment { func, addr, text: text.to_string() }
        }
        "name" => {
            let (symbol, newname) = take_token(rest);
            let (func, symbol) = split_qualifier(symbol);
            let (newname, tail) = take_token(newname);
            if symbol.is_empty() || newname.is_empty() {
                return Err(bad("name needs <symbol> <newname>"));
            }
            if !tail.is_empty() {
                return Err(bad("name takes exactly <symbol> <newname>"));
            }
            Body::Name { func, symbol, newname: newname.to_string() }
        }
        "type" => {
            let (symbol, decl) = take_token(rest);
            let (func, symbol) = split_qualifier(symbol);
            if symbol.is_empty() || decl.is_empty() {
                return Err(bad("type needs <symbol> then a C type"));
            }
            Body::Type { func, symbol, decl: decl.to_string() }
        }
        "format" => {
            let (addr, tail) = take_token(rest);
            let (func, addr) = split_qualifier(addr);
            let addr = parse_vma(&addr).ok_or_else(|| bad("format needs a hex <addr>"))?;
            let (format, tail) = take_token(tail);
            if crate::kuna_constformat::format_code(format).is_none() {
                return Err(bad("format needs <addr> then one of hex, dec, oct, bin, char"));
            }
            let (value, tail) = take_token(tail);
            if !tail.is_empty() {
                return Err(bad("format takes exactly <addr> <format> [<value>]"));
            }
            let value = match value {
                "" => None,
                value => Some(
                    crate::kuna_constformat::parse_value(value)
                        .ok_or_else(|| bad("format's <value> is decimal, or hex with 0x"))?,
                ),
            };
            Body::Format { func, addr, format: format.to_string(), value }
        }
        "isolate" => {
            let (symbol, tail) = take_token(rest);
            let (func, symbol) = split_qualifier(symbol);
            if symbol.is_empty() {
                return Err(bad("isolate needs <symbol>"));
            }
            if !tail.is_empty() {
                return Err(bad("isolate takes exactly <symbol>"));
            }
            Body::Isolate { func, symbol }
        }
        "readonly" | "volatile" => {
            let (addr, size) = parse_range(rest)
                .ok_or_else(|| bad("needs <addr>+<size> (e.g. 0x404028+8)"))?;
            if keyword == "readonly" {
                Body::Readonly { addr, size }
            } else {
                Body::Volatile { addr, size }
            }
        }
        "bytes" => {
            let (addr, payload) = take_token(rest);
            let addr = parse_vma(addr).ok_or_else(|| bad("bytes needs a hex <addr>"))?;
            let (payload, tail) = take_token(payload);
            if payload.is_empty() {
                return Err(bad("bytes needs <addr> then hex, or @FILE of raw bytes"));
            }
            if !tail.is_empty() {
                return Err(bad("bytes takes exactly <addr> <hex|@FILE>"));
            }
            let data = match payload.strip_prefix('@') {
                Some(path) => std::fs::read(path)
                    .map_err(|e| format!("--assert {raw:?}: {path}: {e}"))?,
                None => crate::assertions::parse_hex_bytes(payload)
                    .map_err(|e| bad(&e))?,
            };
            if data.is_empty() {
                return Err(bad("bytes needs at least one byte"));
            }
            Body::Bytes { addr, data }
        }
        "jumptable" => {
            let (addr, targets) = jump_targets(rest).map_err(|e| bad(&e))?;
            Body::JumpTable { addr, targets }
        }
        "flow" => {
            let (addr, kind) = take_token(rest);
            let (func, addr) = split_qualifier(addr);
            let addr = parse_vma(&addr).ok_or_else(|| bad("flow needs a hex <addr>"))?;
            let (kind, tail) = take_token(kind);
            if !tail.is_empty() {
                return Err(bad("flow takes exactly <addr> <flowkind>"));
            }
            // The vocabulary is closed and four words wide, so a misspelling is a
            // usage error here rather than a rejected outcome three phases later.
            if !matches!(kind, "branch" | "call" | "callreturn" | "return") {
                return Err(bad(
                    "flow needs <addr> then one of branch, call, callreturn, return",
                ));
            }
            Body::Flow { func, addr, kind: kind.to_string() }
        }
        "callee" => {
            let (addr, callee) = take_token(rest);
            let (func, addr) = split_qualifier(addr);
            let addr = parse_vma(&addr).ok_or_else(|| bad("callee needs a hex <callsite>"))?;
            let (callee, tail) = take_token(callee);
            if callee.is_empty() || !tail.is_empty() {
                return Err(bad("callee takes exactly <callsite> <name|address>"));
            }
            Body::Callee { func, addr, callee: callee.to_string() }
        }
        "callproto" => {
            let (site, decl) = take_token(rest);
            let (func, site) = split_qualifier(site);
            let addr = parse_vma(&site).ok_or_else(|| bad("callproto needs a hex <callsite>"))?;
            if decl.is_empty() {
                return Err(bad("callproto needs <callsite> then a C declaration"));
            }
            Body::CallProto { func, addr, decl: decl.to_string() }
        }
        "" => return Err("--assert: empty directive".into()),
        other => {
            return Err(format!(
                "--assert {raw:?}: unknown directive {other:?} (want one of \
                 function, typedef, prototype, callproto, data, data-name, import, entry-register, keeps, param, return, comment, flow, \
                 jumptable, callee, name, type, format, isolate, readonly, volatile, mmio-mask, bytes)"
            ))
        }
    };
    Ok(Directive { raw, body })
}
