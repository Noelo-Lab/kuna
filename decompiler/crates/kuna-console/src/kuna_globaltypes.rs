//! Declare a named global that the batch's functions read at two types, and
//! cast each access printed at a type other than the declaration's.
//!
//! The project header declares a global at the one type its direct accesses
//! agree on ([`crate::project`]'s `global_declarations`). Where the functions
//! print it at two types (libtiff's `tiffcp` reads `compression` as `short` in
//! one function and `unsigned short` in another, and libtiff reads `Fltsize`
//! as a `float` in one function and as the `unsigned int` of its bits in
//! another), no declaration is right for every reader, so the header declared
//! none, and every access failed to compile. This pass declares the global
//! once and rewrites each access that was printed at another type `T` as
//! `(*(T *)&name)`: the same bytes, read or written at the type that access
//! printed, so nothing it computes changes. The functions' `globals` then name
//! the one declaration, and the header declares the global once.
//!
//! The declaration:
//!
//! * when every function reads the global at one type, and those types are a
//!   signed and an unsigned variant of one integer type (`short`, `int`,
//!   `long`, `long long`) or character types, the type most of the functions
//!   read it at. C11 6.5p7 lets each of these types access an object of the
//!   others, and qualified types, which it also permits, are not among them.
//! * otherwise, its bytes ([`Rule::Bytes`]): `undefinedN name` for a width of
//!   1, 2, 4 or 8 bytes, the prelude's unsigned integer of that width, and
//!   `undefined1 name[N]` for any other width. It states the extent every
//!   access reads, the extent the header states for a global read at one type,
//!   and no type: each access states the type it reads, and the header's
//!   comment on the line names them ([`note`]). Where an access's type is not
//!   one C11 6.5p7 lets access the declared bytes (a `float` read of an
//!   `unsigned int`, a `long` read of an `unsigned long long`, any access of
//!   the array but a character's), the comment adds that rebuilding the unit
//!   needs `-fno-strict-aliasing`, which the pointer casts the bodies already
//!   print (`*(float *)&a0[0x14]`) need as well. A value conversion would
//!   change the bits a reader sees, and a `memcpy` through a local would need
//!   statement-level rewrites of every store, so neither is attempted.
//!
//! A function that reads the global at two types is declared by the bytes
//! too. Every cast comes from the type the render recorded at that access's own
//! token, never from the function's summary, so two types in one function are
//! cast as two functions' would be; only the first rule counts functions, and
//! so only it needs each function to read the global at one type.
//!
//! A type the program states for the symbol never reaches this pass: a `data`
//! directive locks the symbol's type, the render then prints every access at
//! it, with a value cast where a use wants another, and the functions agree.
//!
//! One layout decides what the header declares and what this pass rewrites
//! ([`crate::project::GlobalLayout`], computed once per batch from the same
//! facts the header reads): a global whose address the header will omit, for
//! another global's extent over it or for an alias at its address, is left
//! alone. The extents are the header's: it drops an agnostic integer
//! placeholder only where a typed integer fact shares its address, and so does
//! the layout, while a wide store merged from adjacent fields still counts.
//!
//! The accesses are the variable tokens the render recorded
//! ([`kuna_decomp::kuna_pointerargs::Name`]). A token is an access of the
//! global only when the render resolved it to the global's own address, and
//! its cast type is the declaration the render emitted that token at, never the
//! function's summary. A token with no emitted type declines the global, unless
//! its function's only facts are an agnostic placeholder and the declaration is
//! an integer, which any such read accepts. A token emitted at another rank than
//! the first rule's declaration declines it too, and so does one emitted at a
//! type no function's facts hold when the bytes declare it. The recorded text
//! is then checked to spell the name as a whole identifier before any edit. A
//! global is left as it was, undeclared, when two functions use it at two
//! widths, when it is an array or an aggregate, when the layout omits it, when
//! any function that uses it, cast or not, has no recorded token for it, or
//! when a recorded token that spells its name does not resolve to its address,
//! has no emitted type it may take, or no longer spells it. That checks the
//! tokens the render recorded; it is not proof that the render recorded every
//! access. A function's agnostic integer placeholder yields to the typed reads,
//! as `global_declarations` has it, so a global with one typed declaration is
//! left to that rule and gets no casts.

use std::collections::{BTreeMap, BTreeSet};

use kuna_decomp::decompile_drive::GlobalInfo;
use kuna_decomp::kuna_pointerargs::Position;

use crate::project::FuncResult;

/// One wrap: the name at byte `at` of a function's text, and its prefix.
struct Wrap {
    at: usize,
    len: usize,
    prefix: String,
}

/// How a global read at two types is declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    /// At the type most functions read it at: each function reads it at one
    /// type, a signed or an unsigned variant of one integer type or a
    /// character type, so each access may alias the declared object.
    Vote,
    /// By its bytes, each access cast to the type it reads.
    Bytes,
}

/// The declaration [`choose`] gives a global, how it chose it, and the
/// results whose `globals` must name it afterwards.
struct Choice {
    declared: GlobalInfo,
    rule: Rule,
    rewrite: Vec<usize>,
}

pub(crate) fn reconcile(results: &mut [FuncResult]) {
    let layout = crate::project::GlobalLayout::of(results);
    let mut by_name: BTreeMap<&str, Vec<(usize, usize)>> = BTreeMap::new();
    for (r, result) in results.iter().enumerate() {
        for (g, global) in result.globals.iter().enumerate() {
            by_name
                .entry(global.name.as_str())
                .or_default()
                .push((r, g));
        }
    }
    let mut chosen: Vec<(String, GlobalInfo, Vec<usize>)> = Vec::new();
    let mut wraps: BTreeMap<usize, Vec<Wrap>> = BTreeMap::new();
    for (name, uses) in &by_name {
        let Some(choice) = choose(results, uses) else {
            continue;
        };
        if layout.omits(&choice.declared) {
            continue;
        }
        match plan(results, uses, name, &choice) {
            Some(planned) if !planned.is_empty() => {
                for (r, wrap) in planned {
                    wraps.entry(r).or_default().push(wrap);
                }
                chosen.push((name.to_string(), choice.declared, choice.rewrite));
            }
            _ => {}
        }
    }
    for (name, declared, rewrite) in &chosen {
        for &r in rewrite {
            let mut kept = false;
            results[r].globals.retain_mut(|global| {
                if &global.name != name {
                    return true;
                }
                *global = declared.clone();
                !std::mem::replace(&mut kept, true)
            });
        }
    }
    for (r, mut edits) in wraps {
        edits.sort_by_key(|w| w.at);
        apply(&mut results[r], &edits);
    }
}

/// The wraps that cast each validated site of `name` printed at a type other
/// than the declaration's, or `None` when a function that uses it has no
/// validated site, or a site's cast cannot be spelled or is one the global may
/// not take. A site with no emitted type takes no cast when its function's
/// facts are all an agnostic placeholder and the declaration is an integer,
/// which any such read accepts, and declines otherwise. Under [`Rule::Vote`] a
/// site emitted at another rank than the declaration's declines; under
/// [`Rule::Bytes`] one emitted at a type no function's facts hold does.
fn plan(
    results: &[FuncResult],
    uses: &[(usize, usize)],
    name: &str,
    choice: &Choice,
) -> Option<Vec<(usize, Wrap)>> {
    let declared = &choice.declared;
    let rank = match choice.rule {
        Rule::Vote => Some(alias_rank(&declared.declaration, name)?),
        Rule::Bytes => None,
    };
    let facts: BTreeSet<&str> = uses
        .iter()
        .map(|&(r, g)| results[r].globals[g].declaration.as_str())
        .collect();
    let mut planned = Vec::new();
    let mut seen = BTreeSet::new();
    for &(r, _) in uses {
        if !seen.insert(r) {
            continue;
        }
        let agnostic = results[r]
            .globals
            .iter()
            .filter(|g| g.name == name)
            .all(|g| g.unknown);
        for site in sites(&results[r], name, declared.address)? {
            let Some(emitted) = site.declaration else {
                if agnostic && declared.integer {
                    continue;
                }
                return None;
            };
            if emitted == declared.declaration {
                continue;
            }
            let allowed = match rank {
                Some(rank) => alias_rank(&emitted, name) == Some(rank),
                None => facts.contains(emitted.as_str()),
            };
            if !allowed {
                return None;
            }
            let wrap = Wrap {
                at: site.at,
                len: name.len(),
                prefix: format!("(*({})&", pointer_to(&emitted, name)?),
            };
            planned.push((r, wrap));
        }
    }
    Some(planned)
}

/// The rank of a plain integer declaration `ty name`, the same for the types
/// C lets one access through the other: a signed or unsigned variant of one
/// integer type, and the three character types (which may access any object).
pub(crate) fn alias_rank(declaration: &str, name: &str) -> Option<u8> {
    let head = declaration.strip_suffix(name)?.trim_end();
    let (mut short, mut chars, mut longs, mut other) = (false, false, 0u8, false);
    for word in head.split_whitespace() {
        match word {
            "signed" | "unsigned" | "int" => {}
            "short" => short = true,
            "char" => chars = true,
            "long" => longs += 1,
            _ => other = true,
        }
    }
    (!other
        && !head.is_empty()
        && longs <= 2
        && [short, chars, longs > 0].iter().filter(|b| **b).count() <= 1)
        .then_some(if chars {
            0
        } else if short {
            1
        } else {
            2 + longs
        })
}

/// The declaration a named global takes, how, and the results whose globals
/// must name it, or `None` when its uses already agree or cannot be
/// reconciled.
fn choose(results: &[FuncResult], uses: &[(usize, usize)]) -> Option<Choice> {
    let first = &results[uses[0].0].globals[uses[0].1];
    let mut per_result: BTreeMap<usize, Vec<&GlobalInfo>> = BTreeMap::new();
    for &(r, g) in uses {
        let global = &results[r].globals[g];
        let scalar = global.direct
            && !global.aggregate
            && !global.elem
            && !global.declaration.ends_with(']')
            && global.place() == first.place()
            && global.size == first.size;
        if !scalar || results[r].error.is_some() || results[r].code.is_none() {
            return None;
        }
        let entries = per_result.entry(r).or_default();
        if !entries.iter().any(|e| e.declaration == global.declaration) {
            entries.push(global);
        }
    }
    let all = || per_result.values().flatten().copied();
    let integers = all().any(|g| !g.unknown) && all().all(|g| g.unknown || g.integer);
    let mut read: Vec<&str> = Vec::new();
    for global in all().filter(|g| !(integers && g.unknown && g.integer)) {
        if !read.contains(&global.declaration.as_str()) {
            read.push(&global.declaration);
        }
    }
    if read.len() < 2 {
        return None;
    }
    read.sort_unstable();
    if let Some(choice) = vote(&per_result) {
        return Some(choice);
    }
    let declaration = bytes(&first.name, first.size)?;
    let declared = GlobalInfo {
        address: first.address,
        name: first.name.clone(),
        declaration,
        size: first.size,
        unknown: false,
        direct: true,
        aggregate: false,
        elem: false,
        integer: bytes_integer(first.size).is_some(),
        read_as: read.iter().map(|d| d.to_string()).collect(),
        space: first.space.clone(),
    };
    Some(Choice {
        declared,
        rule: Rule::Bytes,
        rewrite: per_result.keys().copied().collect(),
    })
}

/// [`Rule::Vote`]: the type most functions read the global at, when each reads
/// it at one type and those types share one [`alias_rank`].
fn vote(per_result: &BTreeMap<usize, Vec<&GlobalInfo>>) -> Option<Choice> {
    let mut single: BTreeMap<usize, &GlobalInfo> = BTreeMap::new();
    for (&r, entries) in per_result {
        let [global] = entries.as_slice() else {
            return None;
        };
        single.insert(r, *global);
    }
    let mut ranks = single
        .values()
        .map(|g| alias_rank(&g.declaration, &g.name));
    let rank = ranks.next()??;
    if !ranks.all(|r| r == Some(rank)) {
        return None;
    }
    let mut counts: Vec<(&GlobalInfo, usize)> = Vec::new();
    for global in single.values() {
        match counts
            .iter_mut()
            .find(|(d, _)| d.declaration == global.declaration)
        {
            Some((_, n)) => *n += 1,
            None => counts.push((global, 1)),
        }
    }
    if counts.len() < 2 {
        return None;
    }
    let declared = counts
        .iter()
        .fold(counts[0], |best, &c| if c.1 > best.1 { c } else { best })
        .0;
    let rewrite = single
        .iter()
        .filter(|(_, g)| g.declaration != declared.declaration)
        .map(|(&r, _)| r)
        .collect();
    Some(Choice {
        declared: declared.clone(),
        rule: Rule::Vote,
        rewrite,
    })
}

/// The unsigned integer the prelude names for a width of `size` bytes, and its
/// C spelling, for the widths it has one of.
fn bytes_integer(size: i64) -> Option<(&'static str, &'static str)> {
    match size {
        1 => Some(("undefined1", "unsigned char")),
        2 => Some(("undefined2", "unsigned short")),
        4 => Some(("undefined4", "unsigned int")),
        8 => Some(("undefined8", "unsigned long long")),
        _ => None,
    }
}

/// The declaration of `name`'s `size` bytes: the prelude's unsigned integer
/// of that width, or an array of `undefined1`.
fn bytes(name: &str, size: i64) -> Option<String> {
    match bytes_integer(size) {
        Some((integer, _)) => Some(format!("{integer} {name}")),
        None if size > 0 => Some(format!("undefined1 {name}[{size}]")),
        None => None,
    }
}

/// The header's comment on a global this pass declared by its bytes: the
/// types the functions read it at, its width, and, when an access's type may
/// not access the declared bytes under C11 6.5p7, that rebuilding the unit
/// needs `-fno-strict-aliasing`. `None` for any other global.
pub(crate) fn note(global: &GlobalInfo) -> Option<String> {
    if global.read_as.is_empty() {
        return None;
    }
    let name = global.name.as_str();
    let types: Vec<String> = global
        .read_as
        .iter()
        .map(|d| type_of(d, name).unwrap_or_else(|| d.clone()))
        .collect();
    let count = match types.len() {
        2 => "two".to_string(),
        3 => "three".to_string(),
        4 => "four".to_string(),
        n => n.to_string(),
    };
    let bytes_type = bytes_integer(global.size);
    let declared = bytes_type.and_then(|(_, spelled)| alias_rank(&format!("{spelled} {name}"), name));
    let aliases = |read: &String| match alias_rank(read, name) {
        Some(0) => true,
        Some(rank) => declared == Some(rank),
        None => bytes_type.is_some_and(|(typedef, _)| read == &format!("{typedef} {name}")),
    };
    let flag = if global.read_as.iter().all(aliases) {
        ""
    } else {
        "; rebuilding needs -fno-strict-aliasing"
    };
    Some(format!(
        "{name} is read at {count} types ({}): declared by its {} bytes, each access cast to the type it reads{flag}",
        types.join(", "),
        global.size
    ))
}

/// The type `declaration` declares `name` at, spelled without the name:
/// `short mode` gives `short`, `char *p` gives `char *`, and `void (*h)(int)`
/// gives `void (*)(int)`.
pub(crate) fn type_of(declaration: &str, name: &str) -> Option<String> {
    let (head, tail) = split_declarator(declaration, name)?;
    Some(if tail.is_empty() {
        head.trim_end().to_string()
    } else {
        format!("{head}{tail}")
    })
}

/// `declaration` around its one whole-identifier `name`.
fn split_declarator<'a>(declaration: &'a str, name: &str) -> Option<(&'a str, &'a str)> {
    let mut found = declaration.match_indices(name).filter(|&(i, _)| {
        !declaration[..i].ends_with(identifier)
            && !declaration[i + name.len()..].starts_with(identifier)
    });
    let (at, _) = found.next()?;
    if found.next().is_some() {
        return None;
    }
    Some((&declaration[..at], &declaration[at + name.len()..]))
}

/// One validated site: where the render printed the name, and the declaration
/// it emitted that token at, if it recorded one.
struct Site {
    at: usize,
    declaration: Option<String>,
}

/// The sites in `result`'s text where the render printed `name`, every one of
/// them resolved to the global at `address` and checked to spell the name as a
/// whole identifier.
fn sites(result: &FuncResult, name: &str, address: u64) -> Option<Vec<Site>> {
    let code = result.code.as_deref()?;
    let record = result.pointerargs.as_ref()?;
    let starts = line_starts(code);
    let mut out = Vec::new();
    for site in record.names.iter().filter(|n| n.text == name) {
        if site.storage != Some(address) {
            return None;
        }
        let at = offset(&starts, site.position)?;
        let spelled = code.get(at..).is_some_and(|s| s.starts_with(name))
            && !code[at + name.len()..].starts_with(identifier)
            && !code[..at].ends_with(identifier);
        if !spelled {
            return None;
        }
        out.push(Site {
            at,
            declaration: site.declaration.clone(),
        });
    }
    (!out.is_empty()).then_some(out)
}

fn identifier(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

pub(crate) fn line_starts(code: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(code.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

pub(crate) fn offset(starts: &[usize], position: Position) -> Option<usize> {
    starts
        .get(position.line.checked_sub(1)?)?
        .checked_add(position.column)
}

/// The type of a pointer to what `declaration` declares `name` as:
/// `short mode` gives `short *`, `char *p` gives `char **`, and a declarator
/// that wraps the name, `void (*h)(int)`, gives `void (*(*))(int)`.
fn pointer_to(declaration: &str, name: &str) -> Option<String> {
    let (head, tail) = split_declarator(declaration, name)?;
    Some(if tail.is_empty() {
        match head.trim_end() {
            h if h.ends_with('*') => format!("{h}*"),
            h => format!("{h} *"),
        }
    } else {
        format!("{head}(*){tail}")
    })
}

/// Rewrite `result`'s text with `wraps` (sorted, never overlapping, since each
/// is one token), and move every position its record holds to the new text.
/// An offset moves by the prefixes of the wraps that begin before it and one
/// `)` for each that ends at or before it, found by binary search.
fn apply(result: &mut FuncResult, wraps: &[Wrap]) {
    let Some(code) = result.code.as_deref() else {
        return;
    };
    let mut out =
        String::with_capacity(code.len() + wraps.iter().map(|w| w.prefix.len() + 1).sum::<usize>());
    let mut previous = 0;
    for w in wraps {
        out.push_str(&code[previous..w.at]);
        out.push_str(&w.prefix);
        out.push_str(&code[w.at..w.at + w.len]);
        out.push(')');
        previous = w.at + w.len;
    }
    out.push_str(&code[previous..]);
    let mut prefixes = vec![0];
    for w in wraps {
        prefixes.push(prefixes[prefixes.len() - 1] + w.prefix.len());
    }
    let moved = |o: usize| {
        o + prefixes[wraps.partition_point(|w| w.at < o)]
            + wraps.partition_point(|w| w.at + w.len <= o)
    };
    let (old, new) = (line_starts(code), line_starts(&out));
    let rebase = |position: &mut Position| {
        if let Some(at) = offset(&old, *position) {
            if let Some(&line) = position.line.checked_sub(1).and_then(|l| new.get(l)) {
                position.column = moved(at) - line;
            }
        }
    };
    if let Some(record) = result.pointerargs.as_mut() {
        for call in &mut record.calls {
            let Some(at) = offset(&old, call.position) else {
                continue;
            };
            let end = moved(at + call.expression.len());
            rebase(&mut call.position);
            if let Some(text) = out.get(moved(at)..end) {
                call.expression = text.to_string();
            }
        }
        for name in &mut record.names {
            rebase(&mut name.position);
        }
    }
    if let Some(detail) = result.detail.as_mut().filter(|d| d.tokens_error.is_none()) {
        detail.tokens.clear();
        detail.tokens_error = Some("global type casts are not in the token map".into());
    }
    result.code = Some(out);
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_pointer_to_the_declared_type_spells_every_declarator() {
        for (declaration, name, pointer) in [
            ("short mode", "mode", Some("short *")),
            (
                "unsigned long maxMalloc",
                "maxMalloc",
                Some("unsigned long *"),
            ),
            ("char *name", "name", Some("char **")),
            (
                "void (*_TIFFerrorHandler)(char *,char *)",
                "_TIFFerrorHandler",
                Some("void (*(*))(char *,char *)"),
            ),
            ("struct mode mode", "mode", None),
        ] {
            assert_eq!(
                super::pointer_to(declaration, name).as_deref(),
                pointer,
                "{declaration}"
            );
        }
    }

    /// The bytes of each width, and the type each declaration names.
    #[test]
    fn the_bytes_and_the_types_read_are_spelled_as_c() {
        assert_eq!(super::bytes("x", 1).as_deref(), Some("undefined1 x"));
        assert_eq!(super::bytes("x", 8).as_deref(), Some("undefined8 x"));
        assert_eq!(super::bytes("x", 3).as_deref(), Some("undefined1 x[3]"));
        assert_eq!(super::bytes("x", 16).as_deref(), Some("undefined1 x[16]"));
        assert_eq!(super::bytes("x", 0), None);
        for (declaration, name, ty) in [
            ("short mode", "mode", Some("short")),
            ("char *name", "name", Some("char *")),
            (
                "void (*_TIFFerrorHandler)(char *,char *)",
                "_TIFFerrorHandler",
                Some("void (*)(char *,char *)"),
            ),
            ("struct mode mode", "mode", None),
        ] {
            assert_eq!(
                super::type_of(declaration, name).as_deref(),
                ty,
                "{declaration}"
            );
        }
    }

    /// The flag is the global's own: a type C lets access the declared bytes
    /// (a character type, or a signed or unsigned variant of the declared
    /// integer, the prelude's typedef included) needs none, any other does.
    #[test]
    fn the_note_asks_for_no_strict_aliasing_only_when_a_read_needs_it() {
        let global = |size: i64, read: &[&str]| kuna_decomp::decompile_drive::GlobalInfo {
            address: 0x5000,
            name: "g".into(),
            declaration: super::bytes("g", size).unwrap_or_default(),
            size,
            unknown: false,
            direct: true,
            aggregate: false,
            elem: false,
            integer: super::bytes_integer(size).is_some(),
            read_as: read.iter().map(|ty| format!("{ty} g")).collect(),
            space: None,
        };
        for (size, read, flag) in [
            (2, ["short", "unsigned short"], false),
            (4, ["int", "unsigned char"], false),
            (8, ["long long", "unsigned long long"], false),
            (8, ["undefined8", "long long"], false),
            (8, ["long", "unsigned long"], true),
            (4, ["float", "unsigned int"], true),
            (16, ["char", "unsigned char"], false),
            (16, ["long double", "unsigned char"], true),
        ] {
            let note = super::note(&global(size, &read)).unwrap();
            assert_eq!(note.ends_with("; rebuilding needs -fno-strict-aliasing"), flag, "{note}");
            assert!(note.starts_with(&format!("g is read at two types ({}, {}): declared by its {size} bytes", read[0], read[1])), "{note}");
        }
        assert_eq!(super::note(&global(4, &[])), None);
    }
}
