//! (kuna `calltargettype`) Declare a synthesized record's called field in a
//! project export, and print its calls bare, where every call agrees.
//!
//! A function's C casts each call through such a field to the call's own type,
//! `(*(void (*)(long))a0->field_0x18)(1)`, because the record is shared by every
//! function that names it and declares the field `void *`. An export holds every
//! call it prints: where all of them state one type, [`reconcile`] drops the
//! casts and [`declare`] gives the header `void (*field_0x18)(long);`. The type
//! dropped at each call is the one the field is declared with, so no call
//! changes. One call that states another type, prints no cast or is not where
//! its render recorded it leaves the field `void *` and every cast in place, as
//! does a streamed export, which has written the bodies before the last call is
//! known.

use std::collections::BTreeMap;
use std::ops::Range;

use crate::kuna_globaltypes::{line_starts, offset};
use crate::project::FuncResult;

/// A field's declaration, by its record and its name.
type Declarations = BTreeMap<(String, String), String>;

/// Drop the cast of every call through a field all calls agree on.
pub(crate) fn reconcile(results: &mut [FuncResult]) {
    let declared = agreed(results);
    if declared.is_empty() {
        return;
    }
    for result in results {
        drop_casts(result, &declared);
    }
}

/// `types`, a header's type block, with each field whose calls [`reconcile`]
/// left bare declared with their type.
pub(crate) fn declare(types: &str, results: &[FuncResult]) -> String {
    let sites = results
        .iter()
        .filter_map(|r| r.pointerargs.as_ref())
        .flat_map(|p| &p.fields);
    let declared: BTreeMap<(&str, &str), &str> = sites
        .filter(|site| site.bare)
        .filter_map(|site| {
            Some((
                (site.record.as_str(), site.field.as_str()),
                site.declaration.as_deref()?,
            ))
        })
        .collect();
    let mut out = String::with_capacity(types.len());
    let mut record = "";
    for line in types.split_inclusive('\n') {
        if let Some(name) = line
            .strip_prefix("struct ")
            .and_then(|l| l.strip_suffix(" {\n"))
        {
            record = name;
        }
        let member = line
            .strip_prefix("    void *")
            .and_then(|l| l.strip_suffix(";\n"));
        match member.and_then(|field| declared.get(&(record, field))) {
            Some(declaration) => out.push_str(&format!("    {declaration};\n")),
            None => out.push_str(line),
        }
    }
    out
}

/// The declaration of each field that every call through it states alike.
fn agreed(results: &[FuncResult]) -> Declarations {
    let mut stated: BTreeMap<(String, String), Option<String>> = BTreeMap::new();
    for result in results {
        let Some(record) = &result.pointerargs else {
            continue;
        };
        for (site, cast) in record.fields.iter().zip(casts(result)) {
            let declaration = cast.and(site.declaration.clone());
            stated
                .entry((site.record.clone(), site.field.clone()))
                .and_modify(|known| {
                    if *known != declaration {
                        *known = None;
                    }
                })
                .or_insert(declaration);
        }
    }
    stated
        .into_iter()
        .filter_map(|(field, declaration)| Some((field, declaration?)))
        .collect()
}

/// Where `result`'s text holds the cast of each call through a field, in the
/// record's order: `None` for one that is not there.
fn casts(result: &FuncResult) -> Vec<Option<Range<usize>>> {
    let (Some(code), Some(record)) = (result.code.as_deref(), &result.pointerargs) else {
        return Vec::new();
    };
    let starts = line_starts(code);
    let find = |site: &kuna_decomp::kuna_pointerargs::FieldSite| {
        let cast = site.cast()?;
        let at = offset(&starts, site.position)?;
        code.get(at..)?
            .starts_with(&cast)
            .then(|| at..at + cast.len())
    };
    record.fields.iter().map(find).collect()
}

/// Take the casts of the calls through `declared` fields out of `result`'s text,
/// and move every position its record holds with it.
fn drop_casts(result: &mut FuncResult, declared: &Declarations) {
    let found = casts(result);
    let (Some(code), Some(record)) = (result.code.as_deref(), result.pointerargs.as_mut()) else {
        return;
    };
    let mut edits = Vec::new();
    for (site, cast) in record.fields.iter_mut().zip(found) {
        let Some(cast) =
            cast.filter(|_| declared.contains_key(&(site.record.clone(), site.field.clone())))
        else {
            continue;
        };
        site.bare = true;
        edits.push((cast.start, cast.end, String::new()));
    }
    if edits.is_empty() {
        return;
    }
    edits.sort_unstable();
    let mut out = code.to_string();
    for (start, end, _) in edits.iter().rev() {
        out.replace_range(*start..*end, "");
    }
    record.renamed(code, &edits);
    if let Some(detail) = &mut result.detail {
        detail.follow_renames(code, &edits, &out, &|name| Some(name.to_string()));
    }
    result.code = Some(out);
}
