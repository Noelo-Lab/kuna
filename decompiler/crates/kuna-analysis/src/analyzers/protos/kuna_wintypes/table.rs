//! The Windows API table's two deflate streams and their line format.
//!
//! `data/win32api/functions.z` and `types.z` are written by
//! `scripts/win32api/gen.py`, whose header says what they are derived from.
//! Each inflates, the first time it is asked, to lines sorted by name:
//!
//! ```text
//! NAME=<targets><body>
//! ```
//!
//! `targets` is one hexadecimal digit of [`X86`], [`X64`], [`ARM64`] and
//! [`NARROW`] bits. A name whose layout or signature differs between them has a
//! line for each. The function stream's first line has an empty name and lists
//! the libraries whose exports it holds. A type is written
//!
//! * `*T` a pointer, `[n]T` an array;
//! * `.x` a primitive: `v` void, `c` char, `w` wchar_t, `h` `s` `t` `i` `j`
//!   `x` `y` the integers u8, i16, u16, i32, u32, i64, u64, `f` `d` the floats,
//!   `n` and `m` the signed and unsigned integers as wide as a pointer;
//! * `NAME;` a line of the type stream.
//!
//! A function body is `[!][~]<result>,<type><name>,...`: `!` for `__cdecl`, `~`
//! for a variable argument list, and a `-` before the name of a parameter the
//! function only writes through. A type body is `t<type>` for a typedef,
//! `=<type>` for a name that is spelled as another type on that target,
//! `f<function>` for a pointer to a function, and `s<size>,<align>;` or
//! `u<size>,<align>;` with `<type><member>@<offset>,...` for a struct or union.

use std::sync::OnceLock;

/// 32-bit x86.
pub(super) const X86: u8 = 1;
/// x86-64.
pub(super) const X64: u8 = 2;
/// AArch64.
pub(super) const ARM64: u8 = 4;
/// Any other 32-bit target.
pub(super) const NARROW: u8 = 8;

/// One inflated stream.
pub(super) struct Table {
    text: String,
}

/// The exports, inflated on the first call.
pub(super) fn functions() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| Table::inflate(include_bytes!("../../../../data/win32api/functions.z")))
}

/// The types the exports mention, inflated on the first call.
pub(super) fn types() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| Table::inflate(include_bytes!("../../../../data/win32api/types.z")))
}

impl Table {
    fn inflate(data: &[u8]) -> Table {
        use std::io::Read;
        let mut text = String::new();
        let read = flate2::read::ZlibDecoder::new(data).read_to_string(&mut text);
        debug_assert!(read.is_ok(), "the checked-in table does not inflate");
        Table { text }
    }

    /// The body of `name` on `target`.
    pub(super) fn find(&self, name: &str, target: u8) -> Option<&str> {
        let bytes = self.text.as_bytes();
        let line_at = |at: usize| {
            let start = bytes[..at].iter().rposition(|&b| b == b'\n').map_or(0, |n| n + 1);
            let end = bytes[at..].iter().position(|&b| b == b'\n').map_or(bytes.len(), |n| at + n);
            (start, end)
        };
        // The first line whose name is not below the one asked for.
        let (mut lo, mut hi) = (0, bytes.len());
        while lo < hi {
            let (start, end) = line_at(lo + (hi - lo) / 2);
            if split(&self.text[start..end]).0.as_bytes() < name.as_bytes() {
                lo = end + 1;
            } else {
                hi = start;
            }
        }
        self.text.get(lo..)?.lines().map(split).take_while(|(n, _)| *n == name).find_map(|(_, body)| {
            let targets = u8::from_str_radix(body.get(..1)?, 16).ok()?;
            if targets & target != 0 { body.get(1..) } else { None }
        })
    }

    /// Every line's name and body, the targets digit included.
    #[cfg(test)]
    pub(super) fn lines(&self) -> impl Iterator<Item = (&str, &str)> {
        self.text.lines().map(split)
    }
}

fn split(line: &str) -> (&str, &str) {
    line.split_once('=').unwrap_or((line, ""))
}

/// Is `dll` (a file name, in any case) a library the function stream covers?
/// An API set forwards to one that is, except the C runtime's.
pub(super) fn covers(dll: &str) -> bool {
    let dll = dll.to_ascii_lowercase();
    let stem = dll.rsplit_once('.').map_or(dll.as_str(), |(stem, _)| stem);
    if stem.starts_with("api-ms-win-") || stem.starts_with("ext-ms-") {
        return !stem.starts_with("api-ms-win-crt-");
    }
    functions().text.lines().next().is_some_and(|l| split(l).1.split(' ').any(|m| m == stem))
}

/// One type, as written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Type<'a> {
    Primitive(u8),
    Pointer(&'a str),
    Array(i32, &'a str),
    Named(&'a str),
}

/// The type `text` starts with, and what follows it. The text a pointer or an
/// array is of is whole, its own rest included.
fn type_at(text: &str) -> Option<(Type<'_>, &str)> {
    match text.as_bytes().first()? {
        b'.' => Some((Type::Primitive(*text.as_bytes().get(1)?), &text[2..])),
        b'*' => {
            let (_, rest) = type_at(&text[1..])?;
            Some((Type::Pointer(&text[1..text.len() - rest.len()]), rest))
        }
        b'[' => {
            let (count, of) = text[1..].split_once(']')?;
            let (_, rest) = type_at(of)?;
            Some((Type::Array(count.parse().ok()?, &of[..of.len() - rest.len()]), rest))
        }
        _ => text.split_once(';').map(|(name, rest)| (Type::Named(name), rest)),
    }
}

/// The type that is the whole of `text`.
pub(super) fn parse_type(text: &str) -> Option<Type<'_>> {
    type_at(text).filter(|(_, rest)| rest.is_empty()).map(|(t, _)| t)
}

/// A parameter: its type, the SDK's name for it (empty for none), and whether
/// the function only writes through it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Parameter<'a> {
    pub of: &'a str,
    pub name: &'a str,
    pub fills: bool,
}

/// An export's or a callback's declaration.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Signature<'a> {
    pub cdecl: bool,
    pub variadic: bool,
    pub ret: &'a str,
    pub params: Vec<Parameter<'a>>,
}

pub(super) fn parse_signature(body: &str) -> Option<Signature<'_>> {
    let (cdecl, body) = body.strip_prefix('!').map_or((false, body), |b| (true, b));
    let (variadic, body) = body.strip_prefix('~').map_or((false, body), |b| (true, b));
    let mut parts = body.split(',');
    let ret = parts.next()?;
    parse_type(ret)?;
    let params = parts.map(|p| {
        let (_, rest) = type_at(p)?;
        let of = &p[..p.len() - rest.len()];
        let (fills, name) = rest.strip_prefix('-').map_or((false, rest), |n| (true, n));
        Some(Parameter { of, name, fills })
    });
    Some(Signature { cdecl, variadic, ret, params: params.collect::<Option<_>>()? })
}

/// A member of a record: its type, name and offset.
pub(super) type Member<'a> = (&'a str, &'a str, i32);

/// What a line of the type stream defines.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Definition<'a> {
    Typedef(&'a str),
    Same(&'a str),
    Function(&'a str),
    Record { union: bool, size: i32, align: i32, members: Vec<Member<'a>> },
}

pub(super) fn parse_definition(body: &str) -> Option<Definition<'_>> {
    let rest = body.get(1..)?;
    match body.as_bytes()[0] {
        b't' => Some(Definition::Typedef(rest)),
        b'=' => Some(Definition::Same(rest)),
        b'f' => Some(Definition::Function(rest)),
        kind @ (b's' | b'u') => {
            let (extent, rest) = rest.split_once(';')?;
            let (size, align) = extent.split_once(',')?;
            let members = rest.split(',').map(|m| {
                let (_, named) = type_at(m)?;
                let (name, offset) = named.split_once('@')?;
                Some((&m[..m.len() - named.len()], name, offset.parse().ok()?))
            });
            Some(Definition::Record {
                union: kind == b'u',
                size: size.parse().ok()?,
                align: align.parse().ok()?,
                members: members.collect::<Option<_>>()?,
            })
        }
        _ => None,
    }
}
