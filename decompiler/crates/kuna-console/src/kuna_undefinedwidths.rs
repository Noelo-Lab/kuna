//! (kuna) A project header defines every `undefinedN` width its text uses as a
//! type and nothing else declares.
//!
//! The printer spells a value of unknown type by its size. The prelude defines
//! some of those spellings: 1 to 8 as C scalars (3, 5, 6 and 7 as the next
//! wider one, with a `sizeof differs` note), and 16 and 32. A 9-byte global
//! (`extern undefined9 _fillmasks_18;`) named a type nothing declared, so the
//! unit did not compile. Each such width becomes a struct holding exactly that
//! many bytes, the spelling the prelude already uses for `undefined32`.
//!
//! The scan reads tokens, not C, so what it finds is evidence, not a resolved
//! type. `uses` collects every word `undefinedN` that stands where a type
//! could go (see there): a width the printer never emitted is not declared,
//! and a value spelled like a width can still be collected, which is why a
//! collected width gets its typedef unless the header declares an object of
//! that name. [`uses_kinds`] also records, per width, whether some use is one
//! that C's grammar admits only as a type ([`Context`] says which uses those
//! are). Only that flag overrides an object of the same name, and where it does
//! the caller refuses the export rather than declare both. The caller removes
//! what the scan cannot see: the typedef names already declared, and the
//! enumerators of the type block ([`enumerators`]), since an enumerator and a
//! typedef share C's ordinary-identifier namespace.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// The widest `undefinedN` a typedef is written for: a datatype's size is an
/// `int4`, so no wider token is a size the printer spells.
const WIDEST: u32 = i32::MAX as u32;

/// Words after which a declaration's type still follows.
const QUALIFIERS: [&str; 10] = [
    "const",
    "volatile",
    "extern",
    "static",
    "register",
    "typedef",
    "restrict",
    "__restrict",
    "inline",
    "__extension__",
];

/// `text` with its comments, string literals and character literals blanked, so
/// a word in one is not read as code. A block comment or literal becomes one
/// space followed by the newlines it held, and a line comment keeps its
/// terminating newline, so every newline of `text` is kept.
pub(crate) fn code_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("/*") {
            let end = after.find("*/").map_or(after.len(), |i| i + 2);
            blank(&mut out, &after[..end]);
            rest = &after[end..];
        } else if rest.starts_with("//") {
            rest = rest.find('\n').map_or("", |i| &rest[i..]);
        } else if c == '"' || c == '\'' {
            let mut chars = rest[1..].char_indices();
            let mut end = rest.len();
            while let Some((i, d)) = chars.next() {
                if d == '\\' {
                    chars.next();
                } else if d == c || d == '\n' {
                    end = 1 + i + d.len_utf8();
                    break;
                }
            }
            blank(&mut out, &rest[..end]);
            rest = &rest[end..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// One space for a blanked span, then the newlines it held.
fn blank(out: &mut String, span: &str) {
    out.push(' ');
    out.extend(span.chars().filter(|&c| c == '\n'));
}

/// The widths of the words in `text` that stand where a type could go: not a call
/// or function name (`undefined9(`), not a member (`x.undefined9`,
/// `p->undefined9`), not assigned (`undefined9 = 0`), and not a declarator
/// (`int undefined9;`, `char *undefined9`): a type follows the start of the
/// text, `;`, `{`, `}`, `(`, `,` or a qualifier such as `extern`, past any
/// `__attribute__((...))` group. This is a candidate set: `consume(undefined9)`
/// and `consume(undefined9 * scale)` are collected too, being as good as a type
/// to the token scan.
#[cfg(test)]
pub(crate) fn uses(text: &str) -> BTreeSet<u32> {
    uses_kinds(text, &mut BTreeMap::new(), Context::Body)
}

/// What kind of text is scanned, which decides what proves a type.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Context {
    /// Declarations only: prototypes, call declarations, the type block, the
    /// globals. A word at a type position followed by a declarator or by `)`
    /// is a type, since no expression grows there.
    Declaration,
    /// A function body, where `a * b` and `f(a (*p))` are expressions too.
    Body,
}

/// As `uses`, recording for each width whether some use is certainly a type:
/// the grammar admits nothing else there. In a [`Context::Declaration`] text
/// that is a declarator after the word (`undefined9 x`, `undefined9 *p`,
/// `undefined9 (*f)`). In a [`Context::Body`] text it is only a use that no
/// expression can spell: a qualifier before it (`const undefined9 *p`), an
/// identifier right after it (`undefined9 x;`), or stars closed by `)` or `,`
/// (`(undefined9 *)p`). A use with none of these, such as `consume(undefined9)`
/// or `consume(undefined9 * scale)`, is unresolved: a type, or the value of a
/// function or global of that name multiplied. The flag is an or over every
/// use of the width in the text so far.
pub(crate) fn uses_kinds(
    text: &str,
    kinds: &mut BTreeMap<u32, bool>,
    context: Context,
) -> BTreeSet<u32> {
    let code = code_text(text);
    let mut out = BTreeSet::new();
    for (start, word) in words(&code) {
        let Some(width) = width_of(word) else {
            continue;
        };
        let end = start + word.len();
        let after = &code[end..];
        let mut before = code[..start].trim_end();
        while let Some(head) = before
            .ends_with(')')
            .then(|| before_attribute(before))
            .flatten()
        {
            before = head;
        }
        let next = after.trim_start().chars().next();
        let qualified = before.chars().next_back().is_some_and(word_char)
            && QUALIFIERS.contains(&last_word(before));
        let after_type = match before.chars().next_back() {
            None | Some(';' | '{' | '}' | '(' | ',') => true,
            Some(_) => qualified,
        };
        if after_type && !after.starts_with('(') && !matches!(next, Some('=' | '}')) {
            out.insert(width);
            let adjacent = next.is_some_and(|c| word_char(c) && !c.is_ascii_digit());
            let declarator = adjacent || matches!(next, Some('*' | '('));
            let stars = after.trim_start_matches(|c: char| c == '*' || c.is_whitespace());
            let closed = after.trim_start().starts_with('*') && stars.starts_with([')', ',']);
            let certain = match context {
                Context::Declaration => declarator,
                Context::Body => qualified || adjacent || closed,
            };
            *kinds.entry(width).or_insert(false) |= certain;
        }
    }
    out
}

/// `text` before the `__attribute__((...))` group it ends with, if it ends with one.
fn before_attribute(text: &str) -> Option<&str> {
    let mut depth = 0_i32;
    for (i, c) in text.char_indices().rev() {
        depth += i32::from(c == ')') - i32::from(c == '(');
        if depth == 0 {
            let head = text[..i].trim_end();
            return (last_word(head) == "__attribute__")
                .then(|| head[..head.len() - "__attribute__".len()].trim_end());
        }
    }
    None
}

/// The names the enumerations in `types` declare as enumerators.
pub(crate) fn enumerators(types: &str) -> BTreeSet<String> {
    let code = code_text(types);
    let mut out = BTreeSet::new();
    for (start, word) in words(&code) {
        if word != "enum" {
            continue;
        }
        let mut rest = code[start + word.len()..].trim_start();
        if let Some((_, tag)) = words(rest).next().filter(|&(at, _)| at == 0) {
            rest = rest[tag.len()..].trim_start();
        }
        let Some(body) = rest.strip_prefix('{') else {
            continue;
        };
        let body = &body[..body.find('}').unwrap_or(body.len())];
        let (mut depth, mut member) = (0_i32, 0);
        for (i, c) in body
            .char_indices()
            .chain(std::iter::once((body.len(), ',')))
        {
            match c {
                '(' | '[' => depth += 1,
                ')' | ']' => depth -= 1,
                ',' if depth == 0 => {
                    if let Some((_, name)) = words(&body[member..i]).next() {
                        out.insert(name.to_string());
                    }
                    member = i + 1;
                }
                _ => {}
            }
        }
    }
    out
}

/// The `undefinedN` spelling of `width`.
pub(crate) fn name(width: u32) -> String {
    format!("undefined{width}")
}

/// The widths in `used` that need a typedef: those whose name no typedef in
/// `declared` and no enumerator in `enumerators` already holds.
pub(crate) fn missing(
    used: &BTreeSet<u32>,
    declared: &BTreeSet<String>,
    enumerators: &BTreeSet<String>,
) -> BTreeSet<u32> {
    used.iter()
        .copied()
        .filter(|&width| !declared.contains(&name(width)) && !enumerators.contains(&name(width)))
        .collect()
}

/// One `typedef struct { unsigned char b[N]; } undefinedN;` line for each of
/// `widths`, in ascending order.
pub(crate) fn typedefs(widths: &BTreeSet<u32>, ccarm: bool) -> String {
    let mut out = String::new();
    if ccarm && !widths.is_empty() {
        out.push_str("#ifdef _CCARM\n");
        for &width in widths {
            let _ = writeln!(out, "typedef struct {{ unsigned int w[{}]; }} {};", width.div_ceil(2), name(width));
        }
        out.push_str("#else\n");
        out.push_str(&typedefs(widths, false));
        out.push_str("#endif\n");
        return out;
    }
    for width in widths {
        let _ = writeln!(
            out,
            "typedef struct {{ unsigned char b[{width}]; }} {};",
            name(*width)
        );
    }
    out
}

fn width_of(word: &str) -> Option<u32> {
    let digits = word.strip_prefix("undefined")?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits
        .parse()
        .ok()
        .filter(|width| (1..=WIDEST).contains(width))
}

/// An identifier character. A non-ASCII character is one, as a C11 compiler
/// reads `café_t`, so every non-word character is ASCII and one byte wide.
fn word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii()
}

fn last_word(text: &str) -> &str {
    let start = text.rfind(|c: char| !word_char(c)).map_or(0, |i| i + 1);
    &text[start..]
}

/// The identifiers of `text` and their offsets. A number is skipped whole, so
/// `1undefined5` holds none.
fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let bytes = text.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || {
        while at < bytes.len() {
            let start = at;
            while at < bytes.len()
                && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_' || !bytes[at].is_ascii())
            {
                at += 1;
            }
            if at == start {
                at += 1;
            } else if !bytes[start].is_ascii_digit() {
                return Some((start, &text[start..at]));
            }
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{code_text, enumerators, missing, typedefs, uses, uses_kinds, Context};

    fn set(widths: &[u32]) -> BTreeSet<u32> {
        widths.iter().copied().collect()
    }

    #[test]
    fn only_whole_words_where_a_type_goes_are_widths() {
        let texts = [
            "extern undefined9 masks;",
            "undefined3 a; undefined8 b; undefined16 c; undefined12 d,undefined12 e;",
            "xundefined7 f; undefined7x g; my_undefined5 h; undefined0 i; undefined",
            "undefinedundefined5 j; undefined1undefined2 k; undefined009 l; undefined4294967295 m;",
            "extern undefined4097 buffer;",
        ];
        let used: BTreeSet<u32> = texts.iter().flat_map(|text| uses(text)).collect();
        assert_eq!(used, set(&[3, 8, 9, 12, 16, 4097]));
        assert!(uses("int a;").is_empty());
    }

    #[test]
    fn a_name_in_a_declarator_call_member_or_literal_is_no_width() {
        for text in [
            "int undefined9(void);",
            "x = undefined9();",
            "int undefined9;",
            "char *undefined9;",
            "a = b * undefined9;",
            "p->undefined9 = 1; q.undefined9 = 2;",
            "undefined9 = 0;",
            "puts(\"undefined9\"); c = 'x'; /* undefined9 */ // undefined9",
            "typedef enum state { undefined9 = 0 } state;",
            "enum state { first, undefined9 }",
            "struct undefined9 { int a; };",
        ] {
            assert!(uses(text).is_empty(), "{text}");
        }
        for text in [
            "const undefined9 x;",
            "void f(int a, undefined9 b);",
            "x = (undefined9 *)p; y = sizeof(undefined9);",
            "struct s { undefined9 member; };",
            "{ int a; undefined9 b; }",
            "__attribute__((noinline)) undefined9 f(void);",
        ] {
            assert_eq!(uses(text), set(&[9]), "{text}");
        }
    }

    #[test]
    fn only_a_use_the_grammar_gives_a_type_is_certain() {
        let kinds = |text: &str, context| {
            let mut kinds = std::collections::BTreeMap::new();
            uses_kinds(text, &mut kinds, context);
            kinds
        };
        for text in [
            "consume(undefined9);",
            "consume(undefined9 * scale);",
            "f(a, undefined9 * b);",
            "{ undefined9 * scale; }",
            "if (undefined9 != 0) {}",
            "n = sizeof(undefined9);",
            "g(undefined9 (*p));",
        ] {
            assert!(!kinds(text, Context::Body)[&9], "{text}");
        }
        for text in [
            "undefined9 x;",
            "const undefined9 *p;",
            "extern undefined9 (*cb)(void);",
            "x = (undefined9 *)p;",
            "n = sizeof(undefined9 * *);",
        ] {
            assert!(kinds(text, Context::Body)[&9], "{text}");
        }
        for text in [
            "void f(undefined9 * scale);",
            "extern undefined9 *p;",
            "void f(undefined9 (*cb)(void));",
            "undefined9 x;",
        ] {
            assert!(kinds(text, Context::Declaration)[&9], "{text}");
        }
        assert!(!kinds("void f(undefined9);", Context::Declaration)[&9]);
    }

    #[test]
    fn literals_and_comments_are_blanked_and_every_newline_stays() {
        let text = "a /* x\ny */ b // c\nd \"e\\\"f\" 'g' \"h\ni";
        assert_eq!(code_text(text), "a  \n b \nd      \ni");
        assert_eq!(
            code_text(text).matches('\n').count(),
            text.matches('\n').count()
        );
    }

    #[test]
    fn a_non_ascii_identifier_or_string_is_no_panic_and_no_width() {
        for text in [
            "void sample(café_t undefined9);",
            "void sample(café_t undefined9, undefined3 f);",
            "typedef int café_t; éundefined9 x; undefined9é y; \"é undefined9\"; // é undefined9",
            "undefined9 naïve;",
        ] {
            let found = uses(text);
            assert_eq!(
                found.contains(&9),
                text.starts_with("undefined9"),
                "{text}: {found:?}"
            );
        }
        assert_eq!(
            uses("void sample(café_t undefined9, undefined3 f);"),
            set(&[3])
        );
        assert_eq!(super::last_word("(café_t"), "café_t");
    }

    #[test]
    fn target_words_cover_the_last_partial_byte() {
        let defs = typedefs(&BTreeSet::from([9, 12]), true);
        assert!(defs.contains("unsigned int w[5]; } undefined9;"));
        assert!(defs.contains("unsigned int w[6]; } undefined12;"));
        assert!(defs.contains("unsigned char b[12]; } undefined12;"));
    }

    #[test]
    fn a_4097_byte_width_is_emitted() {
        let used = uses("extern undefined4097 buffer;");
        let none = BTreeSet::new();
        assert_eq!(
            typedefs(&missing(&used, &none, &none), false),
            "typedef struct { unsigned char b[4097]; } undefined4097;\n"
        );
    }

    #[test]
    fn enumerators_are_read_from_every_enum_body() {
        let types =
            "typedef enum state {\n  idle = 0,\n  undefined9 = (1 << 2),\n  done\n} state;\n\
                     enum { a, b = f(1, 2) };\nenum tag;\nstruct s { int enum_like; };\n";
        let names: Vec<String> = enumerators(types).into_iter().collect();
        assert_eq!(names, ["a", "b", "done", "idle", "undefined9"]);
    }

    #[test]
    fn a_declared_or_enumerated_name_gets_no_typedef() {
        let declared: BTreeSet<String> = ["undefined12".to_string()].into();
        let enumerated: BTreeSet<String> = ["undefined10".to_string()].into();
        let used = set(&[9, 10, 12]);
        let missing = missing(&used, &declared, &enumerated);
        assert_eq!(
            typedefs(&missing, false),
            "typedef struct { unsigned char b[9]; } undefined9;\n"
        );
    }
}
