//! The Windows API table's three files and their line format.
//!
//! `data/win32api/functions.z`, `types.z` and `enums.z` are written by
//! `scripts/win32api/gen.py`, whose header says what they are derived from.
//! Each is a deflated index of the deflated blocks behind it, which hold lines
//! sorted by name. A lookup inflates the block its name is in, once:
//!
//! ```text
//! NAME=<targets><body>
//! ```
//!
//! `targets` is one hexadecimal digit of [`X86`], [`X64`], [`ARM64`] and
//! [`NARROW`] bits. A name whose layout or signature differs between them has a
//! line for each. The function index's first line has an empty name and lists
//! the libraries whose exports the file holds. A type is written
//!
//! * `*T` a pointer, `[n]T` an array;
//! * `.x` a primitive: `v` void, `c` char, `w` wchar_t, `h` `s` `t` `i` `j`
//!   `x` `y` the integers u8, i16, u16, i32, u32, i64, u64, `f` `d` the floats,
//!   `n` and `m` the signed and unsigned integers as wide as a pointer;
//! * `NAME;` a line of the type file.
//!
//! A function body is `[!][~]<result>,<type><name>,...@<library>.<library>...`:
//! `!` for `__cdecl`, `~` for a variable argument list, a `-` before the name
//! of a parameter the function only writes through, and after the `@` the
//! libraries that export it, as indexes into the index's list. A type body is `t<type>` for a typedef,
//! `=<type>` for a name that is spelled as another type on that target,
//! `f<function>` for a pointer to a function, and `s<size>,<align>;` or
//! `u<size>,<align>;` with `<type><member>@<offset>,...` for a struct or union.
//!
//! The lines of `enums.z` say which values the SDK names in a slot, under three
//! prefixes. `f.NAME` is a function's `<result>,<parameter>,...` and
//! `r.NAME` a record's `<offset>:<set>,...`, each naming the value set the
//! metadata ties to that slot, or nothing. `e.NAME` is the set itself, on
//! every target: `<kind><size>;<name>=<hex>,...` in value order, where `kind`
//! is `e` for an enumeration, `f` for flags, `c` for a typedef's constants
//! (`FALSE`) and `h` for a handle's (`HKEY_CURRENT_USER`); `size` is the bytes
//! of the value or `p` for a pointer's, whose values are signed (`-7fffffff`).

use std::sync::OnceLock;

/// 32-bit x86.
pub(super) const X86: u8 = 1;
/// x86-64.
pub(super) const X64: u8 = 2;
/// AArch64.
pub(super) const ARM64: u8 = 4;
/// Any other 32-bit target.
pub(super) const NARROW: u8 = 8;

/// One file.
pub(super) struct Table {
    /// The libraries it covers, separated by spaces.
    libraries: String,
    blocks: Vec<Block>,
}

/// A run of whole lines. The lines of one name are in one block.
struct Block {
    first: String,
    data: &'static [u8],
    text: OnceLock<String>,
}

/// The exports, indexed on the first call.
pub(super) fn functions() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| Table::open(include_bytes!("../../../../data/win32api/functions.z")))
}

/// The types the exports mention, indexed on the first call.
pub(super) fn types() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| Table::open(include_bytes!("../../../../data/win32api/types.z")))
}

/// The value sets of slots, indexed on the first call.
pub(super) fn enums() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| Table::open(include_bytes!("../../../../data/win32api/enums.z")))
}

/// The text `data` starts with, and how many bytes of `data` hold it.
fn inflate(data: &[u8]) -> (String, usize) {
    use std::io::Read;
    let mut text = String::with_capacity(data.len() * 5);
    let mut from = flate2::bufread::ZlibDecoder::new(data);
    let read = from.read_to_string(&mut text);
    debug_assert!(read.is_ok(), "the checked-in table does not inflate");
    (text, from.total_in() as usize)
}

impl Table {
    fn open(file: &'static [u8]) -> Table {
        let (index, used) = inflate(file);
        let mut rest = file.get(used..).unwrap_or(&[]);
        let mut table = Table { libraries: String::new(), blocks: Vec::new() };
        for line in index.lines() {
            if let Some(libraries) = line.strip_prefix('=') {
                table.libraries = libraries.to_string();
                continue;
            }
            let block = line.split_once(' ').and_then(|(size, first)| Some((size.parse().ok()?, first)));
            let Some((data, first)) = block.and_then(|(size, first)| Some((rest.get(..size)?, first))) else { break };
            rest = &rest[data.len()..];
            table.blocks.push(Block { first: first.to_string(), data, text: OnceLock::new() });
        }
        table
    }

    /// The body of `name` on `target`.
    pub(super) fn find(&self, name: &str, target: u8) -> Option<&str> {
        let after = self.blocks.partition_point(|b| b.first.as_str() <= name);
        let block = self.blocks.get(after.checked_sub(1)?)?;
        block.text().lines().map(split).skip_while(|(n, _)| *n < name).take_while(|(n, _)| *n == name).find_map(
            |(_, body)| {
                let targets = u8::from_str_radix(body.get(..1)?, 16).ok()?;
                if targets & target != 0 { body.get(1..) } else { None }
            },
        )
    }

    /// Every line's name and body, the targets digit included.
    #[cfg(test)]
    pub(super) fn lines(&self) -> impl Iterator<Item = (&str, &str)> {
        self.blocks.iter().flat_map(|b| b.text().lines()).map(split)
    }
}

impl Block {
    fn text(&self) -> &str {
        self.text.get_or_init(|| inflate(self.data).0)
    }
}

fn split(line: &str) -> (&str, &str) {
    line.split_once('=').unwrap_or((line, ""))
}

/// Is `dll` (a file name, in any case) a library the function file covers?
/// An API set forwards to one that is, except the C runtime's.
pub(super) fn covers(dll: &str) -> bool {
    let dll = dll.to_ascii_lowercase();
    let stem = dll.rsplit_once('.').map_or(dll.as_str(), |(stem, _)| stem);
    if stem.starts_with("api-ms-win-") || stem.starts_with("ext-ms-") {
        return !stem.starts_with("api-ms-win-crt-");
    }
    functions().libraries.split(' ').any(|m| m == stem)
}

/// The libraries that export the function of the line `body`: none for a
/// line the table adds to the metadata's.
pub(super) fn exporters(body: &str) -> impl Iterator<Item = &'static str> + '_ {
    let listed: Vec<&'static str> = functions().libraries.split(' ').collect();
    body.split_once('@')
        .into_iter()
        .flat_map(|(_, list)| list.split('.'))
        .filter_map(move |i| listed.get(i.parse::<usize>().ok()?).copied())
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
    let body = body.split_once('@').map_or(body, |(signature, _)| signature);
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

/// What a line of the type file defines.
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
