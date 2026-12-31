//! Preserve overlapping character-array views within one relocatable storage owner.
use std::collections::{BTreeMap, BTreeSet, HashSet};

use kuna_decomp::decompile_drive::GlobalInfo;
use kuna_decomp::kuna_dataspace::DataSpace;

/// A memory and an address in it ([`GlobalInfo::place`]).
type Place<'a> = (Option<&'a DataSpace>, u64);

pub(crate) fn declarations<'a>(
    globals: impl Iterator<Item = &'a GlobalInfo>,
    occupied: &BTreeSet<String>,
    header: &[&str],
) -> BTreeMap<Place<'a>, String> {
    let reserved: BTreeSet<&str> = header
        .iter()
        .flat_map(|text| words(text).map(|(_, word)| word))
        .collect();
    let mut by_address: BTreeMap<Place, Vec<&GlobalInfo>> = BTreeMap::new();
    let mut names: BTreeMap<&str, BTreeSet<Place>> = BTreeMap::new();
    for global in globals {
        by_address.entry(global.place()).or_default().push(global);
        names
            .entry(&global.name)
            .or_default()
            .insert(global.place());
    }
    let mut result = BTreeMap::new();
    let mut group = Vec::new();
    let mut reach = (None, 0);
    for (&(space, address), entries) in &by_address {
        if !group.is_empty() && (space, address) >= reach {
            declare_group(&group, &names, occupied, &reserved, &mut result);
            group.clear();
            reach = (space, 0);
        }
        let size = entries
            .iter()
            .map(|g| g.size.max(1) as u64)
            .max()
            .unwrap_or(1);
        reach = (space, reach.1.max(address.saturating_add(size)));
        group.push(entries.as_slice());
    }
    declare_group(&group, &names, occupied, &reserved, &mut result);
    result
}

fn declare_group<'a>(
    group: &[&[&'a GlobalInfo]],
    names: &BTreeMap<&str, BTreeSet<Place>>,
    occupied: &BTreeSet<String>,
    reserved: &BTreeSet<&str>,
    result: &mut BTreeMap<Place<'a>, String>,
) {
    if group.len() < 2 {
        return;
    }
    let Some(views) = group
        .iter()
        .map(|entries| array_view(entries, names))
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    let owner = views[0];
    if views
        .iter()
        .any(|view| occupied.contains(&view.name) || reserved.contains(view.name.as_str()))
    {
        return;
    }
    let Some(end) = owner.address.checked_add(owner.size as u64) else {
        return;
    };
    if views.iter().any(|view| {
        view.address
            .checked_add(view.size as u64)
            .is_none_or(|e| e > end)
    }) {
        return;
    }
    result.insert(owner.place(), format!("extern {};", owner.declaration));
    for view in &views[1..] {
        result.insert(
            view.place(),
            format!(
                "#define {} (*(char (*)[{}])((unsigned char *)&{} + 0x{:x}))",
                view.name,
                view.size,
                owner.name,
                view.address - owner.address,
            ),
        );
    }
}

fn array_view<'a>(
    entries: &[&'a GlobalInfo],
    names: &BTreeMap<&str, BTreeSet<Place>>,
) -> Option<&'a GlobalInfo> {
    let first = *entries.first()?;
    if !crate::kuna_projectfunctionnames::identifier(&first.name)
        || names.get(first.name.as_str())?.len() != 1
        || first.size <= 0
        || first.declaration != format!("char {}[{}]", first.name, first.size)
        || entries.iter().any(|g| {
            g.name != first.name
                || g.declaration != first.declaration
                || g.size != first.size
                || !g.direct
                || g.unknown
                || g.aggregate
                || g.elem
                || g.integer
        })
    {
        return None;
    }
    Some(first)
}

/// Name evidence retained before a streamed export discards function bodies.
#[derive(Default)]
pub struct GlobalAliasNames {
    occupied: BTreeSet<String>,
    widths: BTreeMap<u32, bool>,
    observed: BTreeSet<(u64, String)>,
    stdarg: bool,
    seen: BTreeSet<(u64, String)>,
}

impl GlobalAliasNames {
    /// Retain what `result` says before a streamed export releases its body.
    /// This is the one place the per-function text is scanned for `undefinedN`
    /// widths: the prototype, call declarations and type definitions as
    /// declarations, the body as a body. The variable list is not read: a
    /// variable the C declares is in the body, and the rest name widths no
    /// emitted text uses. The header scans only the text it composes itself,
    /// and any record not observed here.
    pub fn observe(&mut self, result: &crate::project::FuncResult) {
        self.stdarg |= result.stdarg;
        self.seen.insert((result.byte_address, result.name.clone()));
        if result.code.is_some() {
            self.observed
                .insert((result.byte_address, result.name.clone()));
        }
        let mut reserve = |text: &str| {
            self.occupied
                .extend(words(text).map(|(_, word)| word.to_string()));
        };
        use crate::kuna_undefinedwidths::{uses_kinds, Context};
        let declarations = result
            .proto
            .iter()
            .chain(&result.call_declarations)
            .chain(result.types.iter().map(|ty| &ty.definition));
        for text in declarations {
            uses_kinds(text, &mut self.widths, Context::Declaration);
        }
        if let Some(text) = &result.code {
            uses_kinds(text, &mut self.widths, Context::Body);
        }
        reserve(result.proto.as_deref().unwrap_or(""));
        for declaration in &result.call_declarations {
            reserve(declaration);
        }
        for variable in &result.variables {
            reserve(&variable.name);
            reserve(&variable.type_name);
        }
        for ty in &result.types {
            reserve(&ty.definition);
        }
        let visible: HashSet<&str> = result.globals.iter().map(|g| g.name.as_str()).collect();
        for line in result.code.as_deref().unwrap_or("").lines() {
            let declaration = line.contains("; //") && !line.contains("// no-return")
                || line.trim_end().ends_with(';')
                    && !line.contains(['=', '('])
                    && !line.trim_start().starts_with("return ");
            for (offset, word) in words(line) {
                let prefix = line[..offset].trim_end();
                if declaration
                    || !visible.contains(word)
                    || prefix.ends_with('.')
                    || prefix.ends_with("->")
                {
                    reserve(word);
                }
            }
        }
    }

    pub(crate) fn from_results(results: &[crate::project::FuncResult]) -> Self {
        let mut names = Self::default();
        for result in results {
            names.observe(result);
        }
        names
    }

    pub(crate) fn covers(&self, results: &[crate::project::FuncResult]) -> bool {
        results.iter().all(|result| {
            result.error.is_some()
                || self
                    .observed
                    .contains(&(result.byte_address, result.name.clone()))
        })
    }

    /// Whether the printer emitted a folded `va_start` initializer in an observed
    /// result ([`FuncResult::stdarg`](crate::project::FuncResult::stdarg)); the C
    /// text is never searched, so a string literal cannot say so.
    pub(crate) fn stdarg(&self) -> bool {
        self.stdarg
    }

    /// The `undefinedN` widths the observed results may use as types: token
    /// evidence, read from their whole text so a body released since still
    /// counts, each with whether some use is certainly a type
    /// ([`crate::kuna_undefinedwidths::uses_kinds`] says what is certain).
    pub(crate) fn widths(&self) -> &BTreeMap<u32, bool> {
        &self.widths
    }

    /// Whether `result` was observed, with or without a body.
    pub(crate) fn saw(&self, result: &crate::project::FuncResult) -> bool {
        self.seen
            .contains(&(result.byte_address, result.name.clone()))
    }

    pub(crate) fn occupied(&self) -> &BTreeSet<String> {
        &self.occupied
    }
}

fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let bytes = text.as_bytes();
    let mut offset = 0;
    std::iter::from_fn(move || {
        while offset < bytes.len()
            && !(bytes[offset].is_ascii_alphabetic() || bytes[offset] == b'_')
        {
            offset += 1;
        }
        let start = offset;
        while offset < bytes.len()
            && (bytes[offset].is_ascii_alphanumeric() || bytes[offset] == b'_')
        {
            offset += 1;
        }
        (offset > start).then(|| (start, &text[start..offset]))
    })
}

#[cfg(test)]
#[path = "kuna_stringoverlaps/tests.rs"]
mod tests;
