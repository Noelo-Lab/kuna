//! `--types <file.h|dir>` — C declarations loaded from a header for one run.
//!
//! A header is cut into its top-level declarations and each one becomes an
//! ordinary [`Directive`]: a function declaration is a `prototype` for the
//! function or import of that name, and a typedef, or the tag a struct, union
//! or enum declaration defines or declares, is a `typedef`. They are placed
//! ahead of the caller's own `--assert` directives, so a directive stated on the
//! command line still wins. Each directive keeps
//! its `file:line` in [`Directive::raw`] behind [`ORIGIN`], which is how a
//! declaration the C grammar refuses is reported without stopping the others.
//!
//! The text is expected to be preprocessed C. Without `--types-cpp` kuna runs
//! no preprocessor: `#` lines are skipped (a `# <line> "<file>"` marker
//! re-anchors the reported position) and a macro left in a declaration is a
//! rejected declaration. Compiler decorations the grammar has no reading for
//! (`__attribute__((..))`, `__asm__(..)`, `__extension__`, `__restrict`) are
//! dropped, except those that set a record's layout: an attribute's `aligned`
//! and `packed` entries, `_Alignas`, and `__declspec(align(N))` (spelled as
//! `aligned(N)`, after the keyword when it precedes `struct`), which the grammar
//! lays the record out by. An attribute entry that changes a type's size or a
//! record's layout in a way the grammar cannot follow (`mode`, `vector_size`,
//! `ms_struct`, ..) is kept, so its declaration is rejected rather than read
//! with the wrong size. `#pragma pack` lines (continued over `\` lines alike)
//! and leading `_Pragma("pack(..)")` operators are followed with the push/pop
//! stack GCC and Clang keep, Clang expanding the object-like macros the headers
//! `#define` (`--types-cpp` runs with `-dD` to keep them) and GCC not, and a
//! declaration under a pack is handed to the grammar behind the one
//! `_Pragma("pack(N)")` in effect, or, where the two compilers or an `#if` the
//! loader does not evaluate leave it open, behind the candidate packs, which
//! refuses a record whose layout differs between them. Variable declarations
//! are not facts about a type and are skipped.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::assertions::{Body, Directive};

/// Prefix of [`Directive::raw`] for a declaration that came from `--types`.
pub const ORIGIN: &str = "--types ";

/// Largest header (after preprocessing) `--types` accepts.
const MAX_HEADER_BYTES: u64 = 64 << 20;

/// One top-level declaration and where it started, or a directive between
/// declarations the loader follows (`mark` holds it and `text` is empty).
/// `conditional` is set when it stands under an `#if` other than an include
/// guard.
#[derive(Debug, PartialEq)]
struct Chunk {
    file: String,
    line: usize,
    text: String,
    mark: Option<Mark>,
    conditional: bool,
}

/// A directive the loader follows.
#[derive(Debug, PartialEq)]
enum Mark {
    /// `#pragma pack(args)`.
    Pack(String),
    /// `#define NAME text`, with no text for a function-like macro.
    Define(String, Option<String>),
    /// `#undef NAME`.
    Undef(String),
}

/// Load every `--types` path, in order, as directives. A directory contributes
/// its `*.h` files in name order. `cpp` is the `--types-cpp` command.
pub fn load_types(paths: &[String], cpp: Option<&str>) -> Result<Vec<Directive>, String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut known = BTreeMap::new();
    let mut macros = Macros::default();
    for path in paths {
        for file in header_files(path)? {
            let shown = file.to_string_lossy().into_owned();
            let text = match cpp {
                Some(cpp) => preprocess(cpp, &file)?,
                None => read_header(&file)?,
            };
            for (chunk, body) in header_bodies(&shown, &text, &mut known, &mut macros) {
                if seen.insert(body_key(&body)) {
                    let raw = format!("{ORIGIN}{}:{}: {}", chunk.file, chunk.line, chunk.text);
                    out.push(Directive { raw, body });
                }
            }
        }
    }
    Ok(out)
}

/// The declarations of one header with the directive body each states, under
/// the `#pragma pack` in effect where it stands.
fn header_bodies(
    file: &str,
    text: &str,
    known: &mut BTreeMap<String, i128>,
    macros: &mut Macros,
) -> Vec<(Chunk, Body)> {
    let mut pack = PackState::default();
    let mut out = Vec::new();
    for chunk in split_declarations(file, text) {
        match &chunk.mark {
            Some(Mark::Pack(args)) => pack.apply(args, chunk.conditional, macros),
            Some(Mark::Define(name, text)) => macros.define(name, text.as_deref(), chunk.conditional),
            Some(Mark::Undef(name)) => macros.undef(name, chunk.conditional),
            None => {}
        }
        if chunk.mark.is_some() {
            continue;
        }
        let (lead, rest, inner) = take_pragmas(&chunk.text);
        lead.iter().for_each(|(args, under_if)| pack.apply(args, *under_if || chunk.conditional, macros));
        let body = classify(rest, known).map(|body| pack.state(body, rest));
        inner.iter().for_each(|(args, under_if)| pack.apply(args, *under_if || chunk.conditional, macros));
        if let Some(body) = body {
            out.push((chunk, body));
        }
    }
    out
}

/// `file:line: declaration` for a directive `--types` produced.
pub fn origin(raw: &str) -> Option<&str> {
    raw.strip_prefix(ORIGIN)
}

fn body_key(body: &Body) -> String {
    match body {
        Body::Prototype { func, decl } => format!("p {func} {decl}"),
        Body::Typedef { decl } => format!("t {decl}"),
        _ => String::new(),
    }
}

fn header_files(path: &str) -> Result<Vec<PathBuf>, String> {
    let p = Path::new(path);
    if !p.is_dir() {
        return Ok(vec![p.to_path_buf()]);
    }
    let entries = std::fs::read_dir(p).map_err(|e| format!("--types {path}: {e}"))?;
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|f| f.extension().is_some_and(|x| x == "h") && f.is_file())
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!("--types {path}: the directory holds no .h file"));
    }
    Ok(files)
}

fn read_header(file: &Path) -> Result<String, String> {
    let shown = file.display();
    let meta = std::fs::metadata(file).map_err(|e| format!("--types {shown}: {e}"))?;
    if meta.len() > MAX_HEADER_BYTES {
        return Err(format!("--types {shown}: larger than {} MiB", MAX_HEADER_BYTES >> 20));
    }
    let bytes = std::fs::read(file).map_err(|e| format!("--types {shown}: {e}"))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Run the caller's preprocessor over `file` and return what it printed.
/// `-E` is added when the command does not carry it, and `-dD`, which keeps
/// the `#define` lines a macro in a `#pragma pack` is read by.
fn preprocess(cpp: &str, file: &Path) -> Result<String, String> {
    let mut words = cpp.split_whitespace();
    let program = words.next().ok_or("--types-cpp: empty command")?;
    let args: Vec<&str> = words.collect();
    let mut cmd = std::process::Command::new(program);
    if !args.contains(&"-E") {
        cmd.arg("-E");
    }
    if !args.contains(&"-dD") {
        cmd.arg("-dD");
    }
    let out = cmd
        .args(&args)
        .arg(file)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("--types-cpp {cpp:?}: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let first = stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("no diagnostic");
        return Err(format!(
            "--types-cpp {cpp:?} failed on {} ({}): {first}",
            file.display(),
            out.status
        ));
    }
    if out.stdout.len() as u64 > MAX_HEADER_BYTES {
        return Err(format!(
            "--types {}: larger than {} MiB once preprocessed",
            file.display(),
            MAX_HEADER_BYTES >> 20
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Blank out comments, keeping every newline so line numbers hold.
fn strip_comments(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                    if b[i] == b'\n' {
                        out.push(b'\n');
                    }
                    i += 1;
                }
                i = (i + 2).min(b.len());
                out.push(b' ');
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            q @ (b'"' | b'\'') => {
                out.push(q);
                i += 1;
                while i < b.len() && b[i] != q && b[i] != b'\n' {
                    if b[i] == b'\\' && i + 1 < b.len() && b[i + 1] != b'\n' {
                        out.push(b[i]);
                        i += 1;
                    }
                    out.push(b[i]);
                    i += 1;
                }
                if i < b.len() && b[i] == q {
                    out.push(q);
                    i += 1;
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `# <line> "<file>"` or `#line <line> "<file>"`: the position of the NEXT line.
fn line_marker(directive: &str) -> Option<(usize, Option<String>)> {
    let rest = directive.strip_prefix('#')?.trim_start();
    let rest = rest.strip_prefix("line").unwrap_or(rest).trim_start();
    let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    let line = rest[..digits].parse().ok()?;
    let tail = rest[digits..].trim_start();
    let file = tail
        .strip_prefix('"')
        .and_then(|t| t.split_once('"'))
        .map(|(name, _)| name.to_string());
    Some((line, file))
}

/// Cut a header into top-level declarations. A function body is dropped and
/// ends its declaration; an `extern "C" {` wrapper is transparent.
fn split_declarations(file: &str, text: &str) -> Vec<Chunk> {
    let text = strip_comments(text);
    let mut out = Vec::new();
    let mut file = file.to_string();
    let mut line = 0usize;
    let mut cur = String::new();
    let mut start = (file.clone(), 0usize, false);
    let mut conditions = Conditions::default();
    let mut braces = 0usize;
    let mut parens = 0usize;
    let mut body = 0usize;
    // A directive being read over lines that end in `\`, and its first line.
    let mut directive = String::new();
    let mut directive_line = 0usize;
    let mut read = Tail::default();
    for raw in text.split('\n') {
        line = line.saturating_add(1);
        let in_directive = !directive.is_empty() || raw.trim_start().starts_with('#');
        if !in_directive && !raw.trim().is_empty() {
            conditions.code();
        }
        if in_directive {
            if directive.is_empty() {
                directive_line = line;
            }
            let part = raw.trim_end();
            if let Some(head) = part.strip_suffix('\\') {
                directive.push_str(head);
                directive.push(' ');
                continue;
            }
            directive.push_str(part);
            let whole = std::mem::take(&mut directive);
            let whole = whole.trim();
            conditions.directive(whole);
            let conditional = conditions.conditional();
            let at = directive_line;
            if let Some(args) = pack_line(whole) {
                // Inside a declaration it is left in place for the grammar to
                // refuse, and followed after it.
                if body > 0 || cur.is_empty() {
                    out.push(Chunk { file: file.clone(), line: at, text: String::new(), mark: Some(Mark::Pack(args)), conditional });
                } else {
                    let under_if = if conditional { UNDER_IF } else { "" };
                    cur.push_str(&format!(" _Pragma(\"pack({args}){under_if}\") "));
                }
            } else if let Some(mark) = macro_line(whole) {
                out.push(Chunk { file: file.clone(), line: at, text: String::new(), mark: Some(mark), conditional });
            } else if let Some((next, name)) = line_marker(whole) {
                line = next.saturating_sub(1);
                if let Some(name) = name {
                    file = name;
                }
            }
            continue;
        }
        for c in raw.chars() {
            if body > 0 {
                match c {
                    '{' => body += 1,
                    '}' => body -= 1,
                    _ => {}
                }
                if body == 0 {
                    flush(&mut out, &mut cur, &start);
                }
                continue;
            }
            if cur.is_empty() {
                if c.is_whitespace() {
                    continue;
                }
                start = (file.clone(), line, conditions.conditional());
                read = Tail::default();
            }
            match c {
                '{' if braces == 0 && parens == 0 && read.opens_body(&cur) => body = 1,
                '{' if braces == 0 && is_linkage_block(&cur) => cur.clear(),
                '{' => {
                    braces += 1;
                    cur.push(c);
                }
                '}' if braces == 0 => {}
                '}' => {
                    braces -= 1;
                    cur.push(c);
                }
                '(' => {
                    parens += 1;
                    cur.push(c);
                }
                ')' => {
                    parens = parens.saturating_sub(1);
                    cur.push(c);
                }
                ';' if braces == 0 && parens == 0 => flush(&mut out, &mut cur, &start),
                _ if c.is_whitespace() && cur.ends_with(char::is_whitespace) => {}
                _ => cur.push(c),
            }
        }
        if !cur.is_empty() && !cur.ends_with(char::is_whitespace) {
            cur.push(' ');
        }
    }
    flush(&mut out, &mut cur, &start);
    out
}

/// How much of the declaration being cut [`Tail::opens_body`] has read, and
/// whether its last undecorated token there was `)`.
#[derive(Default)]
struct Tail {
    read: usize,
    paren: bool,
}

impl Tail {
    /// Does a `{` after `cur` open a function body (rather than a record that
    /// carries an attribute before its brace)? Asked only where every group is
    /// closed, so what an earlier call read keeps its reading and only the text
    /// added since is tokenized: a declaration is read once, not once per brace.
    fn opens_body(&mut self, cur: &str) -> bool {
        if !cur.trim_end().ends_with(')') {
            return false;
        }
        let toks = undecorated(&words(&cur[self.read..]));
        let mut last = None;
        let mut i = 0;
        while i < toks.len() {
            let after = past_decorations(&toks, i);
            if after == i {
                last = Some(&toks[i]);
                i += 1;
            } else {
                i = after;
            }
        }
        if let Some(last) = last {
            self.paren = last == ")";
        }
        self.read = cur.len();
        self.paren
    }
}

/// `extern "C"` (or `"C++"`) before a `{`. Longer text is never one, which
/// keeps the check constant-time however long the declaration grows.
fn is_linkage_block(cur: &str) -> bool {
    let cur = cur.trim();
    if cur.len() > 256 {
        return false;
    }
    let mut words = cur.split_whitespace();
    words.next() == Some("extern")
        && words.next().is_some_and(|w| w.starts_with('"'))
        && words.next().is_none()
}

fn flush(out: &mut Vec<Chunk>, cur: &mut String, start: &(String, usize, bool)) {
    let text = cur.split_whitespace().collect::<Vec<_>>().join(" ");
    cur.clear();
    if !text.is_empty() {
        out.push(Chunk { file: start.0.clone(), line: start.1, text, mark: None, conditional: start.2 });
    }
}

/// The `#if` nesting of a header read without a preprocessor. An include guard
/// (`#ifndef X` or `#if !defined(X)` whose next directive is `#define X`) is
/// no condition; any other `#if`, `#ifdef` and `#ifndef` is.
#[derive(Default)]
struct Conditions {
    frames: Vec<Frame>,
}

enum Frame {
    /// An `#ifndef X` waiting for its next directive.
    Guard(String),
    IncludeGuard,
    Condition,
}

impl Conditions {
    fn directive(&mut self, line: &str) {
        let toks = words(line.strip_prefix('#').unwrap_or(line));
        let (word, rest) = toks.split_first().map_or(("", &[][..]), |(w, r)| (*w, r));
        if let Some(frame) = self.frames.last_mut() {
            if let Frame::Guard(name) = frame {
                let defines = word == "define" && rest.first() == Some(&name.as_str());
                *frame = if defines { Frame::IncludeGuard } else { Frame::Condition };
                if defines {
                    return;
                }
            }
        }
        match word {
            "ifndef" => self.frames.push(rest.first().map_or(Frame::Condition, |n| Frame::Guard(n.to_string()))),
            "if" => self.frames.push(match rest {
                ["!", "defined", name] | ["!", "defined", "(", name, ")"] => Frame::Guard(name.to_string()),
                _ => Frame::Condition,
            }),
            "ifdef" => self.frames.push(Frame::Condition),
            "elif" | "else" | "elifdef" | "elifndef" => {
                if let Some(frame) = self.frames.last_mut() {
                    *frame = Frame::Condition;
                }
            }
            "endif" => {
                self.frames.pop();
            }
            _ => {}
        }
    }

    /// A line of code: an `#ifndef` it follows is no include guard.
    fn code(&mut self) {
        if let Some(frame @ Frame::Guard(_)) = self.frames.last_mut() {
            *frame = Frame::Condition;
        }
    }

    fn conditional(&self) -> bool {
        self.frames.iter().any(|f| !matches!(f, Frame::IncludeGuard))
    }
}

/// The arguments of a `#pragma pack(..)` line.
fn pack_line(line: &str) -> Option<String> {
    let rest = line.strip_prefix('#')?.trim_start().strip_prefix("pragma")?;
    let rest = rest.strip_prefix(char::is_whitespace)?.trim_start().strip_prefix("pack")?;
    let args = rest.trim_start().strip_prefix('(')?.trim_end().strip_suffix(')')?;
    Some(args.split(',').map(str::trim).collect::<Vec<_>>().join(", "))
}

/// The arguments of one `#pragma pack`, and whether it stands under an `#if`.
type PackPragma = (String, bool);

/// The `_Pragma("pack(..)")` operators of a declaration's text: the arguments
/// of those that open it, the text after them, and the arguments of those
/// later in the text, which are left there, each with whether it stood under
/// an `#if`. Another `_Pragma` that opens it is dropped as a `#pragma` line is.
fn take_pragmas(text: &str) -> (Vec<PackPragma>, &str, Vec<PackPragma>) {
    let mut lead = Vec::new();
    let mut rest = text.trim_start();
    while let Some((operand, after)) = pragma_operator(rest) {
        if let Some(args) = pack_operand(operand) {
            lead.push(args);
        }
        rest = after.trim_start();
    }
    let mut inner = Vec::new();
    let mut scan = rest;
    while let Some(at) = scan.find("_Pragma") {
        let from = &scan[at..];
        match pragma_operator(from) {
            Some((operand, after)) => {
                inner.extend(pack_operand(operand));
                scan = after;
            }
            None => scan = &from["_Pragma".len()..],
        }
    }
    (lead, rest, inner)
}

/// The string operand of a `_Pragma (` `"..."` `)` that opens `text`, and the
/// text after it.
fn pragma_operator(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("_Pragma")?.trim_start().strip_prefix('(')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let close = rest.find('"')?;
    let after = rest[close + 1..].trim_start().strip_prefix(')')?;
    Some((&rest[..close], after))
}

/// The arguments of a `pack(..)` pragma operand, and whether the loader marked
/// it as standing under an `#if`.
fn pack_operand(operand: &str) -> Option<PackPragma> {
    let operand = operand.trim();
    let (operand, under_if) = operand.strip_suffix(UNDER_IF).map_or((operand, false), |o| (o, true));
    pack_line(&format!("#pragma {operand}")).map(|args| (args, under_if))
}

/// The mark after a pragma operand the loader leaves inside a declaration when
/// the pragma stands under an `#if`.
const UNDER_IF: &str = " under #if";

/// The macro a `#define` line defines or an `#undef` line removes.
fn macro_line(line: &str) -> Option<Mark> {
    let rest = line.strip_prefix('#')?.trim_start();
    let (word, rest) = rest.split_at(rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len()));
    let rest = rest.strip_prefix(char::is_whitespace)?.trim_start();
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(rest.len());
    let (name, after) = rest.split_at(end);
    if !is_name(name) {
        return None;
    }
    match word {
        "define" if after.starts_with('(') => Some(Mark::Define(name.to_string(), None)),
        "define" => Some(Mark::Define(name.to_string(), Some(after.trim().to_string()))),
        "undef" => Some(Mark::Undef(name.to_string())),
        _ => None,
    }
}

/// The object-like macros a header has defined so far, which Clang expands in
/// a `#pragma pack` and GCC does not: each one's replacement, or none where
/// the loader cannot tell what it expands to (a function-like macro, or one
/// defined or removed under an `#if`).
#[derive(Default)]
struct Macros(BTreeMap<String, Option<String>>);

/// A `#pragma pack`'s arguments as Clang reads them.
enum Expanded {
    /// They name no macro.
    Same,
    /// The text its macros expand to.
    As(String),
    /// A macro there expands to what the loader cannot tell.
    Unknown,
}

impl Macros {
    fn define(&mut self, name: &str, text: Option<&str>, conditional: bool) {
        let text = text.filter(|_| !conditional).map(str::to_string);
        self.0.insert(name.to_string(), text);
    }

    fn undef(&mut self, name: &str, conditional: bool) {
        if !conditional {
            self.0.remove(name);
        } else if let Some(text) = self.0.get_mut(name) {
            *text = None;
        }
    }

    fn expand(&self, args: &str) -> Expanded {
        let mut active = Vec::new();
        match self.expand_in(args, &mut active) {
            Some((_, false)) => Expanded::Same,
            Some((text, true)) => Expanded::As(text),
            None => Expanded::Unknown,
        }
    }

    /// `text` with its macros expanded, and whether it named one; `None` when
    /// one has no known replacement. A macro is not expanded inside itself.
    fn expand_in(&self, text: &str, active: &mut Vec<String>) -> Option<(String, bool)> {
        if active.len() > 32 {
            return None;
        }
        let mut out = String::new();
        let mut named = false;
        let chars: Vec<char> = text.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let start = i;
            if !(chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                out.push(chars[i]);
                i += 1;
                continue;
            }
            let number = chars[i].is_ascii_digit();
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || (number && chars[i] == '.')) {
                i += 1;
            }
            let tok: String = chars[start..i].iter().collect();
            match self.0.get(&tok) {
                Some(replacement) if !number && !active.contains(&tok) => {
                    let replacement = replacement.as_deref()?;
                    active.push(tok);
                    let (expanded, _) = self.expand_in(replacement, active)?;
                    active.pop();
                    out.push(' ');
                    out.push_str(&expanded);
                    out.push(' ');
                    named = true;
                }
                _ => out.push_str(&tok),
            }
        }
        Some((out, named))
    }
}

/// The `#pragma pack` state of a header: the member alignment in effect (0
/// for none) and the stack `push` saves it on. It is kept four ways: as GCC
/// and as Clang read the pragmas, since a few forms they read differently, and
/// each with every pragma under an `#if` followed and with none of them, since
/// a header read without a preprocessor leaves its conditions unevaluated.
#[derive(Default)]
struct PackState {
    /// GCC, Clang, GCC without the `#if` pragmas, Clang without them.
    readings: [PackStack; 4],
    /// Why GCC's and Clang's readings are apart: the last pragma the two read
    /// differently.
    differs: Option<String>,
    /// The `#if` pragma after which the readings with and without them came
    /// apart.
    conditional: Option<String>,
}

/// A pack the loader cannot tell: Clang expanded a macro it has no
/// replacement for in the pragma that set it.
const UNKNOWN: i32 = -1;

#[derive(Clone, Default, PartialEq)]
struct PackStack {
    current: i32,
    saved: Vec<(Option<String>, i32)>,
    /// Set once a pragma the loader cannot read may have pushed or popped:
    /// every pop then leaves the pack [`UNKNOWN`].
    lost: bool,
}

/// A pack value as written: a C integer literal of 0, 1, 2, 4, 8 or 16.
fn pack_value(n: &str) -> Option<i32> {
    let digits = n.trim_end_matches(&['u', 'U', 'l', 'L'][..]);
    let value = if let Some(hex) = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).ok()?
    } else if let Some(bin) = digits.strip_prefix("0b").or_else(|| digits.strip_prefix("0B")) {
        i64::from_str_radix(bin, 2).ok()?
    } else if digits.len() > 1 && digits.starts_with('0') {
        i64::from_str_radix(&digits[1..], 8).ok()?
    } else {
        digits.parse::<i64>().ok()?
    };
    i32::try_from(value).ok().filter(|n| matches!(n, 0 | 1 | 2 | 4 | 8 | 16))
}

fn is_number(n: &str) -> bool {
    n.starts_with(|c: char| c.is_ascii_digit()) && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
}

fn is_name(n: &str) -> bool {
    n.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl PackStack {
    fn push(&mut self, name: Option<&str>, value: Option<i32>) {
        self.saved.push((name.map(str::to_string), self.current));
        if let Some(value) = value {
            self.current = value;
        }
    }

    fn pop(&mut self) {
        if let Some((_, saved)) = self.saved.pop() {
            self.current = saved;
        }
        if self.lost {
            self.current = UNKNOWN;
        }
    }

    /// Pop down past the entry `name` pushed. `None` when no entry has it.
    fn pop_to(&mut self, name: &str) -> Option<()> {
        if self.lost {
            self.current = UNKNOWN;
            return Some(());
        }
        let at = self.saved.iter().rposition(|(pushed, _)| pushed.as_deref() == Some(name))?;
        self.current = self.saved[at].1;
        self.saved.truncate(at);
        Some(())
    }

    fn lose(&mut self) {
        self.lost = true;
        self.current = UNKNOWN;
    }

    /// Follow one `#pragma pack` of arguments `parts` as Clang (`clang`) or GCC
    /// reads it. Both ignore a value other than 0, 1, 2, 4, 8 or 16, an
    /// argument that is neither a name nor a number, any other malformed pragma
    /// and a `pop` on an empty stack. `pop, N` and `pop, name, N` GCC ignores
    /// and Clang reads as the `pop` and then `pack(N)`; `push, N, name` GCC
    /// reads as `push, name, N` and Clang ignores; a `pop` naming no pushed
    /// entry GCC reads as `pop` and Clang ignores.
    fn apply(&mut self, parts: &[&str], clang: bool) {
        let well_formed = match parts {
            [""] => true,
            _ => parts.iter().all(|p| is_name(p) || is_number(p)),
        };
        if !well_formed {
            return;
        }
        match parts {
            [""] => self.current = 0,
            ["push"] => self.push(None, None),
            ["pop"] => self.pop(),
            [n] if is_number(n) => {
                if let Some(n) = pack_value(n) {
                    self.current = n;
                }
            }
            ["push", n] if is_number(n) => {
                if let Some(n) = pack_value(n) {
                    self.push(None, Some(n));
                }
            }
            ["push", name] => self.push(Some(name), None),
            ["push", name, n] if is_name(name) && is_number(n) => {
                if let Some(n) = pack_value(n) {
                    self.push(Some(name), Some(n));
                }
            }
            ["push", n, name] if is_number(n) && is_name(name) && !clang => {
                if let Some(n) = pack_value(n) {
                    self.push(Some(name), Some(n));
                }
            }
            ["pop", n] if is_number(n) => {
                if let Some(n) = pack_value(n).filter(|_| clang) {
                    self.pop();
                    self.current = n;
                }
            }
            ["pop", name] => {
                if self.pop_to(name).is_none() && !clang {
                    self.pop();
                }
            }
            ["pop", name, n] if is_name(name) && is_number(n) && clang => {
                if let Some(n) = pack_value(n) {
                    let _ = self.pop_to(name);
                    self.current = n;
                }
            }
            _ => {}
        }
    }
}

impl PackState {
    /// Follow one `#pragma pack(args)`, which stands under an `#if` when
    /// `conditional`, with the `macros` defined so far, which Clang expands.
    fn apply(&mut self, args: &str, conditional: bool, macros: &Macros) {
        let parts: Vec<&str> = args.split(',').map(str::trim).collect();
        let expanded = macros.expand(args);
        let clang_parts: Option<Vec<&str>> = match &expanded {
            Expanded::Same => Some(parts.clone()),
            Expanded::As(text) => Some(text.split(',').map(str::trim).collect()),
            Expanded::Unknown => None,
        };
        let follow = |reading: &mut PackStack, clang: bool| match (clang, &clang_parts) {
            (false, _) => reading.apply(&parts, false),
            (true, Some(clang_parts)) => reading.apply(clang_parts, true),
            (true, None) => reading.lose(),
        };
        // Does this pragma itself read differently, from GCC's stack?
        let (mut as_gcc, mut as_clang) = (self.readings[0].clone(), self.readings[0].clone());
        follow(&mut as_gcc, false);
        follow(&mut as_clang, true);
        let read_apart = as_gcc != as_clang;
        for (i, reading) in self.readings.iter_mut().enumerate() {
            if !(conditional && i >= 2) {
                follow(reading, i % 2 == 1);
            }
        }
        let [gcc, clang, gcc_bare, clang_bare] = &self.readings;
        if gcc != clang || gcc_bare != clang_bare {
            if read_apart || self.differs.is_none() {
                self.differs = Some(match expanded {
                    Expanded::Same => format!("GCC and Clang read #pragma pack({args}) differently"),
                    _ => format!("Clang expands the macro in #pragma pack({args}) and GCC does not"),
                });
            }
        } else {
            self.differs = None;
        }
        if gcc != gcc_bare || clang != clang_bare {
            self.conditional.get_or_insert_with(|| args.to_string());
        } else {
            self.conditional = None;
        }
    }

    /// `body` as the grammar reads it here: a declaration that defines a
    /// record behind the `_Pragma` in effect, or, where the readings give
    /// different packs, behind the candidate packs and why they differ, which
    /// the grammar refuses where the record's layout depends on them. A pack
    /// the loader cannot tell stands for every pack.
    fn state(&self, body: Body, text: &str) -> Body {
        let [gcc, clang, gcc_bare, clang_bare] = self.readings.each_ref().map(|r| r.current);
        let mut packs: Vec<i32> = [gcc, clang, gcc_bare, clang_bare]
            .into_iter()
            .flat_map(|p| if p == UNKNOWN { vec![0, 1, 2, 4, 8, 16] } else { vec![p] })
            .collect();
        packs.sort_unstable();
        packs.dedup();
        let joined = packs.iter().map(i32::to_string).collect::<Vec<_>>().join("|");
        let operand = if gcc != gcc_bare || clang != clang_bare {
            let pragma = self.conditional.as_deref().unwrap_or_default();
            format!("pack({joined}) #pragma pack({pragma}) is under an #if, which a header read without its preprocessor does not evaluate")
        } else if gcc != clang {
            format!("pack({joined}) {}", self.differs.as_deref().unwrap_or_default())
        } else if gcc == 0 {
            return body;
        } else {
            format!("pack({gcc})")
        };
        let toks = words(text);
        let record = toks.iter().any(|t| matches!(*t, "struct" | "union")) && toks.contains(&"{");
        if !record {
            return body;
        }
        let under = |decl: String| format!("_Pragma(\"{operand}\") {decl}");
        match body {
            Body::Typedef { decl } => Body::Typedef { decl: under(decl) },
            Body::Prototype { func, decl } => Body::Prototype { func, decl: under(decl) },
            other => other,
        }
    }
}

/// Identifier-shaped words and single punctuation characters.
fn words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut it = text.char_indices().peekable();
    while let Some((at, c)) = it.next() {
        if c.is_whitespace() {
            continue;
        }
        let mut end = at + c.len_utf8();
        if c.is_alphanumeric() || c == '_' {
            while let Some(&(next, d)) = it.peek() {
                if !(d.is_alphanumeric() || d == '_') {
                    break;
                }
                end = next + d.len_utf8();
                it.next();
            }
        }
        out.push(&text[at..end]);
    }
    out
}

/// Drop the compiler decorations the C grammar has no reading for, and spell
/// `__builtin_va_list` as the pointer every supported ABI passes it as. The
/// decorations that change a record's layout stay for the grammar: the
/// `aligned` and `packed` entries of an attribute, `_Alignas`, and
/// `__declspec(align(N))` spelled as `aligned(N)`.
fn undecorated(toks: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(toks.len());
    let mut i = 0;
    while i < toks.len() {
        match toks[i] {
            "__attribute__" | "__attribute" | "__asm__" | "__asm" | "__declspec"
                if toks.get(i + 1) == Some(&"(") =>
            {
                let close = matching(toks, i + 1, "(", ")");
                if let Some(close) = close {
                    let kept = layout_attributes(toks[i], &toks[i + 2..close]);
                    let record = toks.get(close + 1).filter(|t| matches!(**t, "struct" | "union"));
                    if let (true, Some(keyword)) = (toks[i] == "__declspec" && !kept.is_empty(), record) {
                        out.push(keyword.to_string());
                        out.extend(kept);
                        i = close + 2;
                        continue;
                    }
                    out.extend(kept);
                }
                i = close.map_or(toks.len(), |close| close + 1);
                continue;
            }
            "__extension__" | "__restrict" | "__restrict__" | "restrict" | "_Noreturn"
            | "__inline" | "__inline__" | "__cdecl" => {}
            "__const" | "__const__" => out.push("const".into()),
            "__signed__" | "__signed" => out.push("signed".into()),
            "__volatile__" => out.push("volatile".into()),
            "__builtin_va_list" => out.extend(["void".to_string(), "*".to_string()]),
            tok => out.push(tok.to_string()),
        }
        i += 1;
    }
    out
}

/// The layout entries of one decoration whose argument tokens are `inner`, as
/// an `__attribute__` the grammar reads, or nothing.
fn layout_attributes(word: &str, inner: &[&str]) -> Vec<String> {
    let entries: Vec<&[&str]> = match (word, inner) {
        ("__declspec", ["align", "(", value @ .., ")"]) if !value.is_empty() => {
            return [["__attribute__", "(", "(", "aligned", "("].as_slice(), value, [")", ")", ")"].as_slice()]
                .concat()
                .into_iter()
                .map(String::from)
                .collect();
        }
        ("__attribute__" | "__attribute", ["(", list @ .., ")"]) => {
            let mut entries = Vec::new();
            let (mut depth, mut start) = (0usize, 0);
            for (at, tok) in list.iter().enumerate() {
                match *tok {
                    "(" => depth += 1,
                    ")" => depth = depth.saturating_sub(1),
                    "," if depth == 0 => {
                        entries.push(&list[start..at]);
                        start = at + 1;
                    }
                    _ => {}
                }
            }
            entries.push(&list[start..]);
            entries
        }
        _ => return Vec::new(),
    };
    let kept: Vec<&[&str]> = entries
        .into_iter()
        .filter(|e| e.first().is_some_and(|name| keeps_attribute(name)))
        .collect();
    if kept.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = ["__attribute__", "(", "("].map(String::from).to_vec();
    for (n, entry) in kept.iter().enumerate() {
        if n > 0 {
            out.push(",".into());
        }
        out.extend(entry.iter().map(|t| t.to_string()));
    }
    out.extend([")".to_string(), ")".to_string()]);
    out
}

/// Does an `__attribute__` entry named `name` stay for the grammar? The layout
/// entries it reads, and those that change a type's size or a record's layout
/// in a way it cannot follow, which it rejects by name.
fn keeps_attribute(name: &str) -> bool {
    let bare = name.strip_prefix("__").and_then(|n| n.strip_suffix("__")).unwrap_or(name);
    matches!(
        bare,
        "aligned" | "packed" | "mode" | "vector_size" | "ext_vector_type" | "ms_struct" | "gcc_struct" | "randomize_layout"
    )
}

/// Index of the token closing the group opened at `toks[open]`.
fn matching<S: AsRef<str>>(toks: &[S], open: usize, left: &str, right: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, tok) in toks.iter().enumerate().skip(open) {
        if tok.as_ref() == left {
            depth += 1;
        } else if tok.as_ref() == right {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn is_identifier(tok: &str) -> bool {
    tok.starts_with(|c: char| c.is_alphabetic() || c == '_')
}

fn is_word(tok: &str) -> bool {
    tok.starts_with(|c: char| c.is_alphanumeric() || c == '_')
}

fn join(toks: &[String]) -> String {
    let mut out = String::new();
    for (i, tok) in toks.iter().enumerate() {
        let after_word = i > 0 && is_word(&toks[i - 1]);
        let spaced = i > 0 && (matches!(toks[i - 1].as_str(), "," | "=") || tok == "=");
        if spaced || (after_word && (is_word(tok) || tok == "*")) {
            out.push(' ');
        }
        out.push_str(tok);
    }
    out
}

/// The type of an integer constant expression, as C's literal and conversion
/// rules give it. `long` is 32 bits wide on some targets and 64 on others, so a
/// `long` or `unsigned long` value is kept only while it means the same on both.
#[derive(Clone, Copy, PartialEq)]
enum Ty {
    Int,
    UInt,
    Long,
    ULong,
    LLong,
    ULLong,
}

impl Ty {
    /// `v` converted to this type as C converts it, or `None` where C leaves
    /// that undefined or the answer depends on the width of `long`.
    fn value(self, v: i128) -> Option<i128> {
        match self {
            Ty::Int | Ty::Long => i32::try_from(v).ok().map(i128::from),
            Ty::UInt => Some(v.rem_euclid(1 << 32)),
            Ty::ULong => u32::try_from(v).ok().map(i128::from),
            Ty::LLong => i64::try_from(v).ok().map(i128::from),
            Ty::ULLong => Some(v.rem_euclid(1 << 64)),
        }
    }

    fn unsigned(self) -> bool {
        matches!(self, Ty::UInt | Ty::ULong | Ty::ULLong)
    }

    fn rank(self) -> u8 {
        self as u8 / 2
    }

    /// The type the usual arithmetic conversions give `a` and `b`, where it is
    /// the same on every target.
    fn common(a: Ty, b: Ty) -> Option<Ty> {
        if a.unsigned() == b.unsigned() {
            return Some(if a.rank() >= b.rank() { a } else { b });
        }
        let (u, s) = if a.unsigned() { (a, b) } else { (b, a) };
        if u.rank() >= s.rank() {
            Some(u)
        } else {
            (s == Ty::LLong && u == Ty::UInt).then_some(s)
        }
    }

    /// The type named by a cast's keywords; `char` and `short` are not read.
    fn named(words: &[String]) -> Option<Ty> {
        let count = |w: &str| words.iter().filter(|t| *t == w).count();
        let unsigned = match (count("unsigned"), count("signed")) {
            (0, _) => false,
            (1, 0) => true,
            _ => return None,
        };
        if count("char") + count("short") > 0 || count("int") > 1 {
            return None;
        }
        Some(match (count("long"), unsigned) {
            (0, false) => Ty::Int,
            (0, true) => Ty::UInt,
            (1, false) => Ty::Long,
            (1, true) => Ty::ULong,
            (2, false) => Ty::LLong,
            (2, true) => Ty::ULLong,
            _ => return None,
        })
    }
}

/// A C integer literal or one-character constant, with the type C gives it.
fn literal(toks: &[String], at: &mut usize) -> Option<(i128, Ty)> {
    let tok = toks.get(*at)?.as_str();
    if tok == "'" {
        let c = toks.get(*at + 1)?;
        if c.len() != 1 || toks.get(*at + 2).map(String::as_str) != Some("'") {
            return None;
        }
        *at += 3;
        return Some((i128::from(c.as_bytes()[0]), Ty::Int));
    }
    let digits = tok.trim_end_matches(['u', 'U', 'l', 'L']);
    let lower = digits.to_ascii_lowercase();
    let (value, decimal) = if let Some(hex) = lower.strip_prefix("0x") {
        (i128::from_str_radix(hex, 16).ok()?, false)
    } else if let Some(bin) = lower.strip_prefix("0b") {
        (i128::from_str_radix(bin, 2).ok()?, false)
    } else if lower.len() > 1 && lower.starts_with('0') {
        (i128::from_str_radix(&lower[1..], 8).ok()?, false)
    } else {
        (lower.parse().ok()?, true)
    };
    let types: &[Ty] = match (tok[digits.len()..].to_ascii_lowercase().as_str(), decimal) {
        ("", true) => &[Ty::Int],
        ("", false) => &[Ty::Int, Ty::UInt],
        ("u", _) => &[Ty::UInt],
        ("l", _) => &[Ty::Long],
        ("ul" | "lu", _) => &[Ty::ULong],
        ("ll", true) => &[Ty::LLong],
        ("ll", false) => &[Ty::LLong],
        ("ull" | "llu", _) => &[Ty::ULLong],
        _ => return None,
    };
    *at += 1;
    let ty = types.iter().find(|t| t.value(value) == Some(value))?;
    Some((value, *ty))
}

/// An integer constant expression over literals and already-seen enumerators,
/// evaluated as C evaluates it, with a signed `<<` that wraps as GCC and Clang
/// define it. `None` for what C leaves undefined (signed overflow, a shift by
/// the width or more, a division by zero), for an answer that depends on the
/// target, and for a value the C grammar cannot read back (above `i64::MAX`).
/// `min` is the lowest binary precedence this call may consume.
fn constant(
    toks: &[String],
    at: &mut usize,
    min: u8,
    known: &BTreeMap<String, i128>,
    depth: u8,
) -> Option<(i128, Ty)> {
    if depth > 32 {
        return None;
    }
    let tok = toks.get(*at)?.as_str();
    let mut left = match tok {
        "-" | "+" | "~" | "!" => {
            *at += 1;
            let (v, ty) = constant(toks, at, 10, known, depth + 1)?;
            match tok {
                "-" => (ty.value(-v)?, ty),
                "~" => (ty.value(!v)?, ty),
                "!" => (i128::from(v == 0), Ty::Int),
                _ => (v, ty),
            }
        }
        "(" => {
            let close = matching(toks, *at, "(", ")")?;
            let cast = toks[*at + 1..close].iter().all(|t| {
                matches!(t.as_str(), "int" | "long" | "short" | "char" | "signed" | "unsigned")
            });
            if cast && close > *at + 1 {
                let ty = Ty::named(&toks[*at + 1..close])?;
                *at = close + 1;
                let (v, _) = constant(toks, at, 10, known, depth + 1)?;
                let v = match ty {
                    Ty::Int => i128::from(v as i32),
                    Ty::LLong => i128::from(v as i64),
                    _ => ty.value(v)?,
                };
                (v, ty)
            } else {
                *at += 1;
                let v = constant(toks, at, 0, known, depth + 1)?;
                if *at != close {
                    return None;
                }
                *at += 1;
                v
            }
        }
        name if is_identifier(name) => {
            *at += 1;
            (Ty::Int.value(*known.get(name)?)?, Ty::Int)
        }
        _ => literal(toks, at)?,
    };
    loop {
        let one = toks.get(*at).map(String::as_str);
        let two = toks.get(*at + 1).map(String::as_str);
        let (op, width, prec) = match (one, two) {
            (Some("<"), Some("<")) => ("<<", 2, 6),
            (Some(">"), Some(">")) => (">>", 2, 6),
            (Some("|"), next) if next != Some("|") => ("|", 1, 1),
            (Some("^"), _) => ("^", 1, 2),
            (Some("&"), next) if next != Some("&") => ("&", 1, 3),
            (Some("+"), _) => ("+", 1, 7),
            (Some("-"), _) => ("-", 1, 7),
            (Some("*"), _) => ("*", 1, 8),
            (Some("/"), _) => ("/", 1, 8),
            (Some("%"), _) => ("%", 1, 8),
            _ => return Some(left),
        };
        if prec < min {
            return Some(left);
        }
        *at += width;
        let right = constant(toks, at, prec + 1, known, depth + 1)?;
        let ((a, ty), (b, _)) = (left, right);
        left = if op == "<<" || op == ">>" {
            let bits = if matches!(ty, Ty::LLong | Ty::ULLong) { 64 } else { 32 };
            let n = u32::try_from(b).ok().filter(|n| *n < bits)?;
            let v = match (op, ty) {
                (">>", _) => a >> n,
                ("<<", Ty::Int) => i128::from((a as i32 as u32).wrapping_shl(n) as i32),
                ("<<", Ty::LLong) => i128::from((a as i64 as u64).wrapping_shl(n) as i64),
                _ => ty.value(a << n)?,
            };
            (v, ty)
        } else {
            let ty = Ty::common(ty, right.1)?;
            let (a, b) = (ty.value(a)?, ty.value(b)?);
            let v = match op {
                "|" => a | b,
                "^" => a ^ b,
                "&" => a & b,
                "+" => a + b,
                "-" => a - b,
                "*" => a.checked_mul(b)?,
                "/" => a.checked_div(b)?,
                _ => ty.value(a.checked_div(b)?).and(a.checked_rem(b))?,
            };
            (ty.value(v)?, ty)
        };
    }
}

/// The value of `toks` when all of it is one constant expression.
fn whole_constant(toks: &[String], known: &BTreeMap<String, i128>) -> Option<i128> {
    let mut at = 0;
    let (value, _) = constant(toks, &mut at, 0, known, 0)?;
    (at == toks.len() && i64::try_from(value).is_ok()).then_some(value)
}

/// Is `toks` one literal the C grammar reads as C does? A binary literal is
/// not (the grammar stops at its `b`), nor is an enumerator name.
fn read_as_written(toks: &[String]) -> bool {
    let [tok] = toks else { return false };
    tok.starts_with(|c: char| c.is_ascii_digit()) && !tok[1..].starts_with(['b', 'B'])
}

fn push_value(out: &mut Vec<String>, value: i128) {
    if value < 0 {
        out.push("-".into());
    }
    out.push(value.unsigned_abs().to_string());
}

/// Replace each enumerator value and array bound that is a constant
/// expression with its value, which is the only spelling the C grammar reads.
/// `known` carries enumerator values across the declarations of one load.
fn fold_constants(toks: Vec<String>, known: &mut BTreeMap<String, i128>) -> Vec<String> {
    let mut out = Vec::with_capacity(toks.len());
    let closers = closers(&toks);
    let mut i = 0;
    while i < toks.len() {
        let tok = toks[i].as_str();
        if matches!(tok, "aligned" | "__aligned__" | "_Alignas" | "alignas") && toks.get(i + 1).is_some_and(|t| t == "(") {
            if let Some(close) = matching(&toks, i + 1, "(", ")") {
                let inner = &toks[i + 2..close];
                if let Some(value) = whole_constant(inner, known).filter(|_| inner.len() > 1) {
                    out.extend([toks[i].clone(), "(".to_string()]);
                    push_value(&mut out, value);
                    out.push(")".to_string());
                    i = close + 1;
                    continue;
                }
            }
        }
        let close = match tok {
            "[" => closers[i],
            "{" if enum_opens(&toks, i) => closers[i],
            _ => None,
        };
        let Some(close) = close else {
            out.push(toks[i].clone());
            i += 1;
            continue;
        };
        out.push(toks[i].clone());
        let inner = &toks[i + 1..close];
        if tok == "{" {
            fold_enumerators(inner, known, &mut out);
        } else {
            match whole_constant(inner, known).filter(|_| !read_as_written(inner)) {
                Some(value) => push_value(&mut out, value),
                None => out.extend(inner.iter().cloned()),
            }
        }
        out.push(toks[close].clone());
        i = close + 1;
    }
    out
}

/// For each `[` and `{`, the index of the token that closes it: [`matching`]
/// for every group in one pass.
fn closers(toks: &[String]) -> Vec<Option<usize>> {
    let mut out = vec![None; toks.len()];
    let (mut squares, mut braces) = (Vec::new(), Vec::new());
    for (i, tok) in toks.iter().enumerate() {
        match tok.as_str() {
            "[" => squares.push(i),
            "{" => braces.push(i),
            "]" => {
                if let Some(open) = squares.pop() {
                    out[open] = Some(i);
                }
            }
            "}" => {
                if let Some(open) = braces.pop() {
                    out[open] = Some(i);
                }
            }
            _ => {}
        }
    }
    out
}

fn enum_opens(toks: &[String], brace: usize) -> bool {
    let before = |n: usize| brace.checked_sub(n).map(|i| toks[i].as_str());
    before(1) == Some("enum") || (before(2) == Some("enum") && before(1).is_some_and(is_identifier))
}

fn fold_enumerators(inner: &[String], known: &mut BTreeMap<String, i128>, out: &mut Vec<String>) {
    let mut next = Some(0i128);
    for (n, item) in inner.split(|t| t == ",").enumerate() {
        if n > 0 {
            out.push(",".into());
        }
        let Some(name) = item.first() else { continue };
        out.push(name.clone());
        let value = match item.get(1).map(String::as_str) {
            Some("=") => {
                let value = whole_constant(&item[2..], known);
                out.push("=".into());
                match value {
                    Some(value) if !read_as_written(&item[2..]) => push_value(out, value),
                    _ => out.extend(item[2..].iter().cloned()),
                }
                value
            }
            _ => {
                out.extend(item[1..].iter().cloned());
                next
            }
        };
        if let Some(value) = value {
            known.insert(name.clone(), value);
        }
        next = value.and_then(|v| v.checked_add(1));
    }
}

/// Spell an unsized array parameter (`char *argv[]`) as the pointer it is.
fn pointer_parameters(decl: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(decl.len());
    let mut toks = decl.into_iter().peekable();
    while let Some(tok) = toks.next() {
        let bare = tok == "[" && toks.peek().is_some_and(|t| t == "]");
        if bare && out.last().is_some_and(|t| is_identifier(t)) {
            toks.next();
            let name = out.pop().unwrap_or_default();
            out.extend(["*".to_string(), name]);
        } else {
            out.push(tok);
        }
    }
    out
}

/// The directive body one declaration states, or `None` for a declaration that
/// states nothing about a type or a signature (a variable).
fn classify(text: &str, known: &mut BTreeMap<String, i128>) -> Option<Body> {
    let toks = fold_constants(undecorated(&words(text)), known);
    if toks.first()? == "typedef" {
        return Some(Body::Typedef { decl: join(&toks) });
    }
    let lead = toks
        .iter()
        .take_while(|t| matches!(t.as_str(), "extern" | "static" | "inline"))
        .count();
    let decl = &toks[lead..];
    let tag = |end: usize| tag_declaration(&decl[..end]).map(|tag| Body::Typedef { decl: join(tag) });
    let mut braces = 0usize;
    let mut i = 0;
    while i < decl.len() {
        let after = past_decorations(decl, i);
        if after != i {
            i = after;
            continue;
        }
        match decl[i].as_str() {
            "{" => braces += 1,
            "}" => braces = braces.saturating_sub(1),
            "=" if braces == 0 => return tag(i),
            "(" if braces == 0 && matches!(decl.get(i + 1).map(String::as_str), Some("*" | "^")) => return tag(i),
            "(" if braces == 0 => {
                let name = decl.get(i.checked_sub(1)?)?;
                if i < 2 || !is_identifier(name) {
                    return None;
                }
                let func = name.clone();
                return Some(Body::Prototype { func, decl: join(&pointer_parameters(decl.to_vec())) });
            }
            _ => {}
        }
        i += 1;
    }
    tag(decl.len())
}

/// The index past the `__attribute__`s that start at `at`, or `at` itself:
/// after a record's closing brace they set the record, while an `_Alignas` there
/// aligns the object the declaration declares.
fn past_attributes(toks: &[String], mut at: usize) -> usize {
    while toks.get(at).is_some_and(|t| t == "__attribute__") && toks.get(at + 1).is_some_and(|t| t == "(") {
        at = matching(toks, at + 1, "(", ")").map_or(toks.len(), |close| close + 1);
    }
    at
}

/// The index past the layout decorations ([`undecorated`] keeps) that start at
/// `at`, or `at` itself.
fn past_decorations(toks: &[String], mut at: usize) -> usize {
    while toks.get(at).is_some_and(|t| matches!(t.as_str(), "__attribute__" | "_Alignas" | "alignas"))
        && toks.get(at + 1).is_some_and(|t| t == "(")
    {
        at = matching(toks, at + 1, "(", ")").map_or(toks.len(), |close| close + 1);
    }
    at
}

/// Qualifiers and storage classes a variable of a record type may start with.
const QUALIFIERS: &[&str] = &["const", "volatile", "register", "auto", "_Thread_local", "thread_local", "__thread"];

/// The tag a `struct`, `union` or `enum` declaration names or defines, without
/// the qualifiers before it or the variables after it: `const struct s { int a; }
/// v` states `struct s { int a; }`, and `struct s` alone declares the tag. A
/// record with no tag states nothing beyond the variable it types. The
/// record's layout decorations stay with it.
fn tag_declaration(decl: &[String]) -> Option<&[String]> {
    let mut first = 0;
    loop {
        let after = past_decorations(decl, first);
        if after != first {
            first = after;
        } else if decl.get(first).is_some_and(|t| QUALIFIERS.contains(&t.as_str())) {
            first += 1;
        } else {
            break;
        }
    }
    let decl = decl.get(first..)?;
    let keyword = decl.first()?.as_str();
    if !matches!(keyword, "struct" | "union" | "enum") {
        return None;
    }
    let tag = past_decorations(decl, 1);
    let named = decl.get(tag).is_some_and(|t| is_identifier(t));
    let mut open = past_decorations(decl, if named { tag + 1 } else { tag });
    if keyword == "enum" && decl.get(open).is_some_and(|t| t == ":") {
        open = decl.iter().position(|t| t == "{")?;
    }
    match decl.get(open).map(String::as_str) {
        Some("{") => {
            let close = matching(decl, open, "{", "}")?;
            let end = past_attributes(decl, close + 1);
            (named || end == decl.len()).then(|| &decl[..end])
        }
        None if named => Some(decl),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
