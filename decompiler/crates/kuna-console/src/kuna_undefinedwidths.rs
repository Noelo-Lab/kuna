//! (kuna) A project header defines every `undefinedN` width it or its bodies
//! name as a type and nothing else declares.
//!
//! The printer spells a value of unknown type by its size. The prelude defines
//! some of those spellings: 1 to 8 as C scalars (3, 5, 6 and 7 as the next
//! wider one, with a `sizeof differs` note), and 16 and 32. A 9-byte global
//! (`extern undefined9 _fillmasks_18;`) named a type nothing declared, so the
//! unit did not compile. Each such width becomes a struct holding exactly that
//! many bytes, the spelling the prelude already uses for `undefined32`.

use std::collections::BTreeSet;
use std::fmt::Write as _;

/// The widest `undefinedN` a typedef is written for: a datatype's size is an
/// `int4`, so no wider token is a size the printer spells.
const WIDEST: u32 = i32::MAX as u32;

/// One `typedef struct { unsigned char b[N]; } undefinedN;` line for each width
/// `texts` use as a type that no typedef in `prelude` or the type block `types`
/// declares, in ascending order. A width spelled like a function or object in
/// `symbols` is left alone: a typedef of that name would redeclare it.
pub(crate) fn typedefs<'a>(
    prelude: &str,
    types: &str,
    symbols: &BTreeSet<String>,
    texts: impl Iterator<Item = &'a str>,
) -> String {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    let mut widths = BTreeSet::new();
    for text in texts {
        for (at, _) in text.match_indices("undefined") {
            let tail = &text[at + "undefined".len()..];
            let digits = tail.len() - tail.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if digits == 0
                || tail.starts_with('0')
                || word(text[..at].chars().next_back())
                || word(tail[digits..].chars().next())
                || tail[digits..].starts_with('(')
            {
                continue;
            }
            if let Ok(width @ 1..=WIDEST) = tail[..digits].parse::<u32>() {
                widths.insert(width);
            }
        }
    }
    let declared: BTreeSet<String> = typedef_names(prelude).into_iter().chain(typedef_names(types)).collect();
    let mut out = String::new();
    for width in widths {
        let name = format!("undefined{width}");
        if !declared.contains(&name) && !symbols.contains(&name) {
            let _ = writeln!(out, "typedef struct {{ unsigned char b[{width}]; }} {name};");
        }
    }
    out
}

/// The names the typedefs in `text` declare: `undefined9` in
/// `typedef unsigned char undefined9[9];` and in
/// `typedef struct { unsigned char b[9]; } undefined9;`, but not a member named
/// `undefined9` inside a record. Comments and preprocessor lines are skipped,
/// and a trailing `__attribute__` is not part of the declarator.
fn typedef_names(text: &str) -> BTreeSet<String> {
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim_start().starts_with('#')).collect();
    let lines = lines.join("\n");
    let mut code = String::with_capacity(lines.len());
    let mut rest = lines.as_str();
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("/*") {
            rest = after.find("*/").map_or("", |i| &after[i + 2..]);
            code.push(' ');
        } else if rest.starts_with("//") {
            rest = rest.find('\n').map_or("", |i| &rest[i..]);
        } else {
            code.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    let mut out = BTreeSet::new();
    let (mut depth, mut start) = (0_i32, 0);
    for (i, c) in code.char_indices() {
        match c {
            '{' | '(' | '[' => depth += 1,
            '}' | ')' | ']' => depth -= 1,
            ';' if depth == 0 => {
                if let Some(name) = typedef_name(&code[start..i]) {
                    out.insert(name);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    out
}

/// The name one statement declares if it is a typedef.
fn typedef_name(statement: &str) -> Option<String> {
    let statement = statement.trim_start();
    let statement = statement.strip_prefix("__extension__").map_or(statement, str::trim_start);
    let rest = statement.strip_prefix("typedef")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.rfind("__attribute__").map_or(rest, |i| &rest[..i]);
    let declarator = rest.rfind('}').map_or(rest, |i| &rest[i + 1..]);
    let name = crate::project::declarator_name(declarator);
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::typedefs;

    #[test]
    fn only_whole_words_of_widths_the_prelude_lacks_are_defined() {
        let prelude = "typedef unsigned int undefined3; /* note */\ntypedef unsigned long long undefined8;\n\
                       #if defined(__SIZEOF_INT128__)\n\
                       __extension__ typedef unsigned __int128 undefined16 __attribute__((aligned(1)));\n\
                       #else\ntypedef struct { unsigned char b[16]; } undefined16;\n#endif\n";
        let texts = [
            "extern undefined9 masks;",
            "undefined3 a; undefined8 b; undefined16 c; undefined12 d,undefined12 e;",
            "xundefined7 f; undefined7x g; my_undefined5 h; undefined0 i; undefined",
            "undefinedundefined5 j; undefined1undefined2 k; undefined009 l; undefined4294967295 m;",
            "extern undefined4097 buffer;",
        ];
        let none = BTreeSet::new();
        assert_eq!(
            typedefs(prelude, "", &none, texts.into_iter()),
            "typedef struct { unsigned char b[9]; } undefined9;\n\
             typedef struct { unsigned char b[12]; } undefined12;\n\
             typedef struct { unsigned char b[4097]; } undefined4097;\n"
        );
        assert_eq!(typedefs(prelude, "", &none, ["int a;"].into_iter()), "");
    }

    /// A typedef the type block writes, in either form, declares its width; a
    /// record member of that name does not.
    #[test]
    fn a_width_counts_as_declared_only_by_a_typedef_of_its_name() {
        let texts = ["extern undefined9 masks; extern undefined12 more; extern undefined10 rest;"];
        let types = "typedef struct {\n  unsigned char b[12];\n} undefined12;\n\
                     typedef unsigned char undefined10[10];\n\
                     struct state {\n  int undefined9;\n};\n";
        assert_eq!(
            typedefs("", types, &BTreeSet::new(), texts.into_iter()),
            "typedef struct { unsigned char b[9]; } undefined9;\n"
        );
    }

    /// A function named like a width is a symbol, not a use of the type, and a
    /// typedef of its name would redeclare it.
    #[test]
    fn a_function_named_like_a_width_keeps_its_name() {
        let texts = ["int undefined9(void);", "x = undefined9();"];
        assert_eq!(typedefs("", "", &BTreeSet::new(), texts.into_iter()), "");
        let symbols: BTreeSet<String> = ["undefined9".to_string()].into();
        assert_eq!(typedefs("", "", &symbols, ["extern undefined9 masks;", "int undefined9(void);"].into_iter()), "");
    }
}
