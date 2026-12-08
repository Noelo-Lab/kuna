//! (kuna) A project header defines every `undefinedN` width it or its bodies
//! name that the recompile prelude does not.
//!
//! The printer spells a value of unknown type by its size, and the prelude
//! defines only the widths C has a scalar for (1 to 8) plus 16 and 32. A 9-byte
//! global (`extern undefined9 _fillmasks_18;`) named a type nothing declared,
//! so the unit did not compile. Each such width becomes a byte array of that
//! width, the spelling the prelude already uses for `undefined32`.

use std::collections::BTreeSet;
use std::fmt::Write as _;

/// One `typedef struct { unsigned char b[N]; } undefinedN;` line for each width
/// `texts` name that `prelude` does not define, in ascending order.
pub(crate) fn typedefs<'a>(prelude: &str, texts: impl Iterator<Item = &'a str>) -> String {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    let mut widths = BTreeSet::new();
    for text in texts {
        let mut rest = text;
        while let Some(at) = rest.find("undefined") {
            let before = rest[..at].chars().next_back();
            let tail = &rest[at + "undefined".len()..];
            let digits = tail.len() - tail.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if digits > 0 && !word(before) && !word(tail[digits..].chars().next()) {
                if let Ok(width) = tail[..digits].parse::<u32>() {
                    widths.insert(width);
                }
            }
            rest = &tail[digits..];
        }
    }
    let mut out = String::new();
    for width in widths {
        let name = format!("undefined{width}");
        let declared = prelude.contains(&format!(" {name};")) || prelude.contains(&format!(" {name} "));
        if width > 0 && !declared {
            let _ = writeln!(out, "typedef struct {{ unsigned char b[{width}]; }} {name};");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::typedefs;

    #[test]
    fn only_whole_words_of_widths_the_prelude_lacks_are_defined() {
        let prelude = "typedef unsigned int undefined3; /* note */\ntypedef unsigned long long undefined8;\n\
                       __extension__ typedef unsigned __int128 undefined16 __attribute__((aligned(1)));\n";
        let texts = [
            "extern undefined9 masks;",
            "undefined3 a; undefined8 b; undefined16 c; undefined12 d,undefined12 e;",
            "xundefined7 f; undefined7x g; my_undefined5 h; undefined0 i; undefined",
        ];
        assert_eq!(
            typedefs(prelude, texts.into_iter()),
            "typedef struct { unsigned char b[9]; } undefined9;\n\
             typedef struct { unsigned char b[12]; } undefined12;\n"
        );
        assert_eq!(typedefs(prelude, ["int a;"].into_iter()), "");
    }
}
