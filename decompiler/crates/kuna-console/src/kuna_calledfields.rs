//! (kuna `calltargettype`) Declare a synthesized record's called field, and
//! print its calls bare, where every call a finished batch prints agrees.
//!
//! A function's C casts each call through such a field to the call's own type,
//! `(*(void (*)(long))a0->field_0x18)(1)`, because the record is shared by every
//! function that names it and declares the field `void *`. A buffered batch holds
//! every call it prints: where all of them state one type, [`reconcile`] drops
//! the casts and gives the field `void (*field_0x18)(long);` in each definition
//! the results carry, the `structdefs` preamble in `code` and the `types` list,
//! and [`declare`] does so in a project header. The type dropped at each call is
//! the one the field is declared with, so no call changes. One call that states
//! another type, prints no cast or is not where its render recorded it leaves
//! the field `void *` and every cast in place, as does a streamed export, which
//! has written the bodies before the last call is known.

use std::collections::BTreeMap;
use std::ops::Range;

use crate::kuna_globaltypes::{line_starts, offset};
use crate::project::FuncResult;

/// The declaration of each field, by its record's name and its own.
type Declarations = BTreeMap<String, BTreeMap<String, String>>;

/// Replacements of byte spans of one text, in order.
type Edits = Vec<(usize, usize, String)>;

/// Drop the cast of every call through a field all calls agree on, and declare
/// that field wherever a result defines its record.
pub(crate) fn reconcile(results: &mut [FuncResult]) {
    let declared = agreed(results);
    if declared.is_empty() {
        return;
    }
    for result in results {
        rewrite(result, &declared);
    }
}

/// `types`, a header's type block, with each field whose calls [`reconcile`]
/// left bare declared with their type.
pub(crate) fn declare(types: &str, results: &[FuncResult]) -> String {
    let mut declared = Declarations::new();
    let sites = results
        .iter()
        .filter_map(|r| r.pointerargs.as_ref())
        .flat_map(|p| &p.fields);
    for site in sites.filter(|site| site.bare) {
        if let Some(declaration) = &site.declaration {
            declared
                .entry(site.record.clone())
                .or_default()
                .insert(site.field.clone(), declaration.clone());
        }
    }
    edited(types, &members(types, &declared))
}

/// The declaration of each field that every call through it states alike.
fn agreed(results: &[FuncResult]) -> Declarations {
    let mut stated: BTreeMap<(&str, &str), Option<&str>> = BTreeMap::new();
    for result in results {
        let Some(record) = &result.pointerargs else {
            continue;
        };
        for (site, cast) in record.fields.iter().zip(casts(result)) {
            let declaration = cast.and(site.declaration.as_deref());
            stated
                .entry((&site.record, &site.field))
                .and_modify(|known| {
                    if *known != declaration {
                        *known = None;
                    }
                })
                .or_insert(declaration);
        }
    }
    let mut declared = Declarations::new();
    for ((record, field), declaration) in stated {
        if let Some(declaration) = declaration {
            declared
                .entry(record.to_string())
                .or_default()
                .insert(field.to_string(), declaration.to_string());
        }
    }
    declared
}

/// Where `result`'s text holds the cast of each call through a field, in the
/// record's order: `None` for one that is not there.
fn casts(result: &FuncResult) -> Vec<Option<Range<usize>>> {
    let (Some(code), Some(record)) = (result.code.as_deref(), &result.pointerargs) else {
        return Vec::new();
    };
    if record.fields.is_empty() {
        return Vec::new();
    }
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

/// Take the casts of the calls through `declared` fields out of `result`'s text
/// and declare those fields in the definitions it carries, moving every position
/// it holds with the text. No edit adds or removes a line.
fn rewrite(result: &mut FuncResult, declared: &Declarations) {
    let found = casts(result);
    let mut edits = Edits::new();
    if let Some(record) = &mut result.pointerargs {
        for (site, cast) in record.fields.iter_mut().zip(found) {
            let known = declared
                .get(&site.record)
                .is_some_and(|fields| fields.contains_key(&site.field));
            if let Some(cast) = cast.filter(|_| known) {
                site.bare = true;
                edits.push((cast.start, cast.end, String::new()));
            }
        }
    }
    for ty in &mut result.types {
        let fields = members(&ty.definition, declared);
        if !fields.is_empty() {
            ty.definition = edited(&ty.definition, &fields);
        }
    }
    let Some(code) = result.code.as_deref() else {
        return;
    };
    // The preamble and `types` are one decision (`structdefs`), so a result with
    // no types has none. It ends before the line that opens the body.
    if !result.types.is_empty() {
        let preamble = code.split("\n{\n").next().unwrap_or(code);
        edits.extend(members(preamble, declared));
    }
    if edits.is_empty() {
        return;
    }
    edits.sort_unstable();
    let out = edited(code, &edits);
    if let Some(record) = &mut result.pointerargs {
        record.renamed(code, &edits);
    }
    if let Some(detail) = &mut result.detail {
        detail.follow_called_fields(code, &edits, &out);
    }
    result.code = Some(out);
}

/// The edits that declare each `void *` member of a record defined in `text`
/// with its type in `declared`.
fn members(text: &str, declared: &Declarations) -> Edits {
    let mut edits = Edits::new();
    let mut fields = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let line = line.trim_end_matches('\n');
        if let Some(name) = line.strip_prefix("struct ").and_then(|l| l.strip_suffix(" {")) {
            fields = declared.get(name);
        } else if line.starts_with('}') {
            fields = None;
        }
        let Some(member) = line.strip_prefix("    void *").and_then(|l| l.strip_suffix(';')) else {
            continue;
        };
        if let Some(declaration) = fields.and_then(|f| f.get(member)) {
            edits.push((start + 4, start + line.len() - 1, declaration.clone()));
        }
    }
    edits
}

/// `text` with `edits` made.
fn edited(text: &str, edits: &Edits) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for (start, end, to) in edits {
        out.push_str(&text[from..*start]);
        out.push_str(to);
        from = *end;
    }
    out.push_str(&text[from..]);
    out
}
