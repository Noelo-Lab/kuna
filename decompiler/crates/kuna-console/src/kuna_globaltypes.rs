//! Declare a named global that the batch's functions read at two types, and
//! cast the accesses of the functions that read it at the other one.
//!
//! The project header declares a global at the one type its direct accesses
//! agree on ([`crate::project`]'s `global_declarations`). Where two functions
//! print it at two types (libtiff's `tiffcp` reads `compression` as `short` in
//! one function and `unsigned short` in another), no declaration is right for
//! both, so the header declared none, and every access failed to compile. This
//! pass picks the type most of those functions use and rewrites each access of
//! a function that used another type `T` as `(*(T *)&name)`: the same bytes,
//! read or written at the type that function printed, so nothing it computes
//! changes. Its `globals` then name the chosen declaration, and the header
//! declares the global once.
//!
//! The cast is an lvalue of another type over the declared object, which C
//! defines only for a type of the same rank that differs in signedness
//! (C11 6.5p7: `short` and `unsigned short`, `int` and `unsigned int`) or for
//! the character types, so those are the only pairs reconciled. Two types of
//! one width that C does not let alias (`float` and `unsigned int`, `long` and
//! `long long`, a pointer and an integer) leave the global undeclared, with the
//! header's comment naming both: a value conversion would change the bits a
//! reader sees, and a `memcpy` through a local would need statement-level
//! rewrites of every store, so neither is attempted.
//!
//! The accesses are the variable tokens the render recorded
//! ([`kuna_decomp::kuna_pointerargs::Name`]). A token is an access of the
//! global only when the render resolved it to the global's own address; the
//! text is then checked to spell the name as a whole identifier before any
//! edit. A global is left as it was, undeclared, when a function uses it at
//! two types, when two functions use it at two widths (a wide store gcc merged
//! from adjacent fields), when it is an array, when another global's extent
//! overlaps it (the header omits such a declaration, and a cast around an
//! undeclared name would only hide the diagnostic), when any function that uses
//! it, cast or not, has no record of an access, or when a recorded token that
//! spells its name does not resolve to its address or no longer spells it. That
//! is a check of the tokens the render recorded, not proof that it recorded
//! every access. A function's agnostic integer placeholder yields to the typed
//! reads, as `global_declarations` has it, so a global with one typed
//! declaration is left to that rule and gets no casts.

use std::collections::BTreeMap;

use kuna_decomp::decompile_drive::GlobalInfo;
use kuna_decomp::kuna_pointerargs::Position;

use crate::project::FuncResult;

/// One wrap: the name at byte `at` of a function's text, and its prefix.
struct Wrap {
    at: usize,
    len: usize,
    prefix: String,
}

pub(crate) fn reconcile(results: &mut [FuncResult]) {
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
        let Some((declared, cast)) = choose(results, uses) else {
            continue;
        };
        if overlapped(results, name, &declared) {
            continue;
        }
        match plan(results, uses, name, &declared, &cast) {
            Some(planned) if !planned.is_empty() => {
                for (r, wrap) in planned {
                    wraps.entry(r).or_default().push(wrap);
                }
                chosen.push((name.to_string(), declared, cast));
            }
            _ => {}
        }
    }
    for (name, declared, cast) in &chosen {
        for &r in cast {
            for global in results[r].globals.iter_mut().filter(|g| &g.name == name) {
                *global = declared.clone();
            }
            results[r].globals.dedup();
        }
    }
    for (r, mut edits) in wraps {
        edits.sort_by_key(|w| w.at);
        apply(&mut results[r], &edits);
    }
}

/// The wraps that cast every access of `name` in the results that must cast,
/// or `None` when a function that uses it, cast or not, has no access the
/// render resolved to its storage, or a cast cannot be spelled.
fn plan(
    results: &[FuncResult],
    uses: &[(usize, usize)],
    name: &str,
    declared: &GlobalInfo,
    cast: &[usize],
) -> Option<Vec<(usize, Wrap)>> {
    let mut planned = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for &(r, g) in uses {
        if !seen.insert(r) {
            continue;
        }
        let found = sites(&results[r], name, declared.address)?;
        if !cast.contains(&r) {
            continue;
        }
        let prefix = format!(
            "(*({})&",
            pointer_to(&results[r].globals[g].declaration, name)?
        );
        planned.extend(found.into_iter().map(|at| {
            let wrap = Wrap {
                at,
                len: name.len(),
                prefix: prefix.clone(),
            };
            (r, wrap)
        }));
    }
    Some(planned)
}

/// True when another global's extent overlaps `declared`'s, whose declaration
/// the header then omits.
fn overlapped(results: &[FuncResult], name: &str, declared: &GlobalInfo) -> bool {
    let end = |g: &GlobalInfo| g.address.saturating_add(g.size.max(1) as u64);
    results
        .iter()
        .flat_map(|r| &r.globals)
        .any(|g| g.name != name && g.address < end(declared) && declared.address < end(g))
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

/// The declaration a named global takes, and the results that must cast to
/// it, or `None` when its uses already agree or cannot be reconciled.
fn choose(results: &[FuncResult], uses: &[(usize, usize)]) -> Option<(GlobalInfo, Vec<usize>)> {
    let first = &results[uses[0].0].globals[uses[0].1];
    let mut per_result: BTreeMap<usize, &GlobalInfo> = BTreeMap::new();
    for &(r, g) in uses {
        let global = &results[r].globals[g];
        let scalar = global.direct
            && !global.aggregate
            && !global.elem
            && !global.declaration.ends_with(']')
            && global.address == first.address
            && global.size == first.size;
        if !scalar || results[r].error.is_some() || results[r].code.is_none() {
            return None;
        }
        match per_result.insert(r, global) {
            Some(other) if other.declaration != global.declaration => return None,
            _ => {}
        }
    }
    let integers = per_result.values().any(|g| !g.unknown)
        && per_result.values().all(|g| g.unknown || g.integer);
    let typed: std::collections::BTreeSet<&str> = per_result
        .values()
        .filter(|g| !(integers && g.unknown && g.integer))
        .map(|g| g.declaration.as_str())
        .collect();
    if typed.len() < 2 {
        return None;
    }
    let mut ranks = per_result
        .values()
        .map(|g| alias_rank(&g.declaration, &g.name));
    let rank = ranks.next()??;
    if !ranks.all(|r| r == Some(rank)) {
        return None;
    }
    let mut counts: Vec<(&GlobalInfo, usize)> = Vec::new();
    for global in per_result.values() {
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
    let cast = per_result
        .iter()
        .filter(|(_, g)| g.declaration != declared.declaration)
        .map(|(&r, _)| r)
        .collect();
    Some((declared.clone(), cast))
}

/// The byte offsets in `result`'s text where the render printed `name`, every
/// one of them resolved to the global at `address` and checked to spell the
/// name as a whole identifier.
fn sites(result: &FuncResult, name: &str, address: u64) -> Option<Vec<usize>> {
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
        out.push(at);
    }
    (!out.is_empty()).then_some(out)
}

fn identifier(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn line_starts(code: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(code.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

fn offset(starts: &[usize], position: Position) -> Option<usize> {
    starts
        .get(position.line.checked_sub(1)?)?
        .checked_add(position.column)
}

/// The type of a pointer to what `declaration` declares `name` as:
/// `short mode` gives `short *`, `char *p` gives `char **`, and a declarator
/// that wraps the name, `void (*h)(int)`, gives `void (*(*))(int)`.
fn pointer_to(declaration: &str, name: &str) -> Option<String> {
    let mut found = declaration.match_indices(name).filter(|&(i, _)| {
        !declaration[..i].ends_with(identifier)
            && !declaration[i + name.len()..].starts_with(identifier)
    });
    let (at, _) = found.next()?;
    if found.next().is_some() {
        return None;
    }
    let (head, tail) = (&declaration[..at], &declaration[at + name.len()..]);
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
}
