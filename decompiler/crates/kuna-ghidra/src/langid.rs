//! Name the SLEIGH language and compiler spec a registerProgram describes.
//!
//! Java sends no language id: the pspec is the language's processor-spec file
//! as text, the cspec is the compiler spec Java re-encodes, and the tspec has
//! only the address spaces and endianness (`DecompInterface.initializeProcess`).
//! Standalone kuna gates its target passes on the five-part id
//! (`x86:LE:32:default:windows`), so this finds the processor spec among the
//! repo's own `.ldefs`, `.pspec` and `.cspec` files (`build.rs`), keeps the
//! languages that use it with the session's endianness and address size, and
//! picks the language and compiler whose compiler spec has the same default
//! prototype and the most features in common with the one sent. A compiler
//! spec the repo lacks (no candidate has its default prototype) keeps the
//! language and names the compiler `unknown`, so no compiler-specific pass
//! turns on.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::xml::{xml_tree, Element};

mod generated {
    include!(concat!(env!("OUT_DIR"), "/language_specs.rs"));
}

/// The smallest share of features a processor spec must have in common with
/// the sent one to stand for it when no file matches it exactly (a Ghidra
/// release whose pspec differs from the repo's copy).
const MIN_PSPEC_SIMILARITY: f64 = 0.8;

/// The `language:compiler` id (`x86:LE:32:default:windows`) of the session
/// whose registerProgram documents these are, or `None` when no repo language
/// fits.
pub fn resolve(pspec: &[u8], cspec: &[u8], tspec: &[u8]) -> Option<String> {
    let (big_endian, address_bits) = tspec_shape(tspec)?;
    resolve_in(generated::FILES, pspec, cspec, big_endian, address_bits)
}

/// The endianness and default-space address width in bits of a tspec.
fn tspec_shape(tspec: &[u8]) -> Option<(bool, u32)> {
    let doc = xml_tree(tspec).ok()?;
    let root = doc.get_root();
    let big_endian = attr(root, "bigendian").as_deref() == Some("true");
    let spaces = root.get_children().iter().find(|c| c.get_name() == "spaces")?;
    let default = attr(spaces, "defaultspace")?;
    let space = spaces.get_children().iter().find(|s| attr(s, "name").as_deref() == Some(&default))?;
    let bytes: u32 = attr(space, "size")?.parse().ok()?;
    Some((big_endian, bytes * 8))
}

/// One language/compiler pair the repo's ldefs list.
struct Candidate {
    language: String,
    compiler: String,
    cspec: String,
    size: u32,
    deprecated: bool,
    /// The id's endian field names the data endianness (`BE`, not `LEBE`).
    plain_endian: bool,
    /// How many compilers the language lists: of two languages with the same
    /// spec files, the general one (`v8A`) lists more than the special one
    /// (`AppleSilicon`).
    compilers: usize,
}

fn resolve_in(
    files: &[(&str, &[u8])],
    pspec: &[u8],
    cspec: &[u8],
    big_endian: bool,
    address_bits: u32,
) -> Option<String> {
    let mut candidates = Vec::new();
    for pspec_file in match_pspec(files, pspec) {
        let (processor, name) = (top_dir(pspec_file), file_name(pspec_file));
        for (path, bytes) in files {
            if !path.ends_with(".ldefs") || top_dir(path) != processor {
                continue;
            }
            let Ok(doc) = xml_tree(bytes) else { continue };
            for lang in doc.get_root().get_children() {
                if lang.get_name() != "language"
                    || attr(lang, "processorspec").as_deref() != Some(name)
                    || (attr(lang, "endian").as_deref() == Some("big")) != big_endian
                {
                    continue;
                }
                let (Some(id), Some(size)) = (attr(lang, "id"), attr(lang, "size")) else { continue };
                let compilers: Vec<_> =
                    lang.get_children().iter().filter(|c| c.get_name() == "compiler").collect();
                let endian = if big_endian { "BE" } else { "LE" };
                for comp in &compilers {
                    let (Some(spec), Some(cid)) = (attr(comp, "spec"), attr(comp, "id")) else { continue };
                    let Some(cspec) = find_spec(files, path, &spec) else { continue };
                    candidates.push(Candidate {
                        language: id.clone(),
                        compiler: cid,
                        cspec,
                        size: size.parse().unwrap_or(0),
                        deprecated: attr(lang, "deprecated").as_deref() == Some("true"),
                        plain_endian: id.split(':').nth(1) == Some(endian),
                        compilers: compilers.len(),
                    });
                }
            }
        }
    }
    if candidates.iter().any(|c| c.size == address_bits) {
        candidates.retain(|c| c.size == address_bits);
    }
    let sent = CspecFeatures::new(cspec)?;
    let mut best: Option<(Rank, &Candidate)> = None;
    for cand in &candidates {
        let Some((_, bytes)) = files.iter().find(|(p, _)| *p == cand.cspec.as_str()) else { continue };
        let Some(features) = CspecFeatures::new(bytes) else { continue };
        let key = (
            features.default_proto == sent.default_proto,
            similarity(&sent.features, &features.features),
            !cand.deprecated,
            cand.plain_endian,
            cand.language.split(':').nth(3) == Some("default"),
            cand.compilers,
        );
        if best.as_ref().is_none_or(|(b, _)| key > *b) {
            best = Some((key, cand));
        }
    }
    let ((same_default, ..), cand) = best?;
    let compiler = if same_default { cand.compiler.as_str() } else { "unknown" };
    Some(format!("{}:{compiler}", cand.language))
}

/// A candidate's rank: the same `<default_proto>`, cspec similarity, not
/// deprecated, an id whose endian field is plain, the `default` variant, the
/// number of compilers its language lists.
type Rank = (bool, f64, bool, bool, bool, usize);

/// The repo pspecs the sent one is: the files whose text matches it apart
/// from whitespace, else those with the most features in common.
fn match_pspec<'a>(files: &[(&'a str, &[u8])], pspec: &[u8]) -> Vec<&'a str> {
    let squeeze = |b: &[u8]| b.iter().filter(|c| !c.is_ascii_whitespace()).copied().collect::<Vec<u8>>();
    let sent = squeeze(pspec);
    let pspecs: Vec<_> = files.iter().filter(|(p, _)| p.ends_with(".pspec")).collect();
    let same: Vec<&str> = pspecs.iter().filter(|(_, b)| squeeze(b) == sent).map(|(p, _)| *p).collect();
    if !same.is_empty() {
        return same;
    }
    let Some(sent) = pspec_features(pspec) else { return Vec::new() };
    let scored: Vec<(f64, &str)> = pspecs
        .iter()
        .filter_map(|(p, b)| Some((similarity(&sent, &pspec_features(b)?), *p)))
        .collect();
    let top = scored.iter().map(|s| s.0).fold(0.0, f64::max);
    if top < MIN_PSPEC_SIMILARITY {
        return Vec::new();
    }
    scored.into_iter().filter(|s| s.0 == top).map(|s| s.1).collect()
}

fn top_dir(path: &str) -> &str {
    path.split('/').next().unwrap_or("")
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The spec file an ldefs names: beside it, else elsewhere in its processor
/// (`old/` ldefs name the current files).
fn find_spec(files: &[(&str, &[u8])], ldefs: &str, name: &str) -> Option<String> {
    let dir = ldefs.rsplit_once('/').map_or("", |(d, _)| d);
    let beside = format!("{dir}/{name}");
    if files.iter().any(|(p, _)| *p == beside) {
        return Some(beside);
    }
    files
        .iter()
        .find(|(p, _)| top_dir(p) == top_dir(ldefs) && file_name(p) == name)
        .map(|(p, _)| p.to_string())
}

fn attr(el: &Element, name: &str) -> Option<String> {
    el.get_attribute_value(name).ok().map(|v| String::from_utf8_lossy(v).into_owned())
}

fn walk(el: &Rc<Element>, f: &mut dyn FnMut(&Rc<Element>)) {
    f(el);
    for child in el.get_children() {
        walk(child, f);
    }
}

/// Program counter, named registers, context fields and properties.
fn pspec_features(bytes: &[u8]) -> Option<BTreeSet<String>> {
    let doc = xml_tree(bytes).ok()?;
    let mut out = BTreeSet::new();
    walk(doc.get_root(), &mut |el| {
        let named = |key: &str| attr(el, key).unwrap_or_default();
        match el.get_name() {
            "programcounter" => {
                out.insert(format!("pc:{}", named("register")));
            }
            "register" => {
                out.insert(format!("reg:{}", named("name")));
            }
            "set" => {
                out.insert(format!("ctx:{}", named("name")));
            }
            "property" => {
                out.insert(format!("prop:{}", named("key")));
            }
            _ => {}
        }
    });
    Some(out)
}

/// Attributes that a compiler spec file and Java's encoding of it both carry.
const CSPEC_ATTRIBUTES: &[&str] =
    &["name", "storage", "first", "extrapop", "stackshift", "value", "targetop"];

/// Attributes also compared inside a parameter entry or rule.
const ENTRY_ATTRIBUTES: &[&str] = &["minsize", "maxsize", "align", "extension"];

/// Elements whose children (parameter entries, rules, registers) are compared
/// whole.
const ENTRY_LISTS: &[&str] = &[
    "input",
    "output",
    "unaffected",
    "killedbycall",
    "likelytrash",
    "internal_storage",
    "localrange",
    "paramrange",
];

/// What a compiler spec says, in terms a spec file and Java's re-encoding of
/// it (`CompilerSpec.encode`) share: register names become offsets, `group`s
/// are flattened, default attributes are spelled out and data organization
/// defaults are left out, so only these survive.
struct CspecFeatures {
    /// The names of the `<default_proto>` models.
    default_proto: Vec<String>,
    /// Each element's path under its enclosing model or fixup, with each entry
    /// or rule of a list as one whole signature.
    features: BTreeSet<String>,
}

impl CspecFeatures {
    fn new(bytes: &[u8]) -> Option<CspecFeatures> {
        let doc = xml_tree(bytes).ok()?;
        let root = doc.get_root();
        if root.get_name() != "compiler_spec" {
            return None;
        }
        let mut seen = BTreeMap::new();
        for child in root.get_children() {
            visit(child, "", &mut seen);
        }
        let default_proto = root
            .get_children()
            .iter()
            .filter(|c| c.get_name() == "default_proto")
            .flat_map(|d| d.get_children().iter().map(|p| attr(p, "name").unwrap_or_default()))
            .collect();
        let features =
            seen.into_iter().flat_map(|(f, n)| (0..n).map(move |i| format!("{f}#{i}"))).collect();
        Some(CspecFeatures { default_proto, features })
    }
}

fn visit(el: &Rc<Element>, scope: &str, seen: &mut BTreeMap<String, u32>) {
    let tag = el.get_name();
    match tag {
        "group" => {
            for child in el.get_children() {
                visit(child, scope, seen);
            }
            return;
        }
        // Java writes a return address into every model.
        "returnaddress" if !scope.is_empty() => return,
        "data_organization" => {
            for child in el.get_children().iter().filter(|c| c.get_name() == "pointer_size") {
                *seen.entry(format!("/pointer_size{}", attributes(child, &["value"]))).or_default() += 1;
            }
            return;
        }
        _ => {}
    }
    if ENTRY_LISTS.iter().any(|list| scope.rsplit('/').next() == Some(list)) {
        *seen.entry(format!("{scope}/{}", signature(el))).or_default() += 1;
        return;
    }
    let feature = match tag {
        "register" | "addr" | "varnode" => format!("{scope}/{}", location(el)),
        _ => format!("{scope}/{tag}{}", attributes(el, CSPEC_ATTRIBUTES)),
    };
    *seen.entry(feature.clone()).or_default() += 1;
    if matches!(tag, "register" | "addr" | "varnode" | "pcode") {
        return;
    }
    let scope = match tag {
        "prototype" | "resolveprototype" | "callfixup" | "callotherfixup" => feature,
        _ => format!("{scope}/{tag}"),
    };
    for child in el.get_children() {
        visit(child, &scope, seen);
    }
}

/// A storage location by its space (register names and offsets don't compare).
fn location(el: &Element) -> String {
    if el.get_name() == "register" {
        return "loc:register".into();
    }
    let space = attr(el, "space").unwrap_or_default();
    match attr(el, "offset").filter(|_| space == "stack") {
        Some(offset) => format!("loc:stack@{}", normalize(&offset)),
        None => format!("loc:{space}"),
    }
}

/// An entry or rule with everything under it.
fn signature(el: &Rc<Element>) -> String {
    if matches!(el.get_name(), "register" | "addr" | "varnode") {
        return location(el);
    }
    let keys: Vec<&str> = CSPEC_ATTRIBUTES.iter().chain(ENTRY_ATTRIBUTES).copied().collect();
    let children: Vec<String> = el.get_children().iter().map(signature).collect();
    format!("{}{}{{{}}}", el.get_name(), attributes(el, &keys), children.join("|"))
}

/// The listed attributes, numbers in decimal; `metatype` stands for `storage`
/// as Java writes it, and a datatype's default size bounds are left out.
fn attributes(el: &Element, keys: &[&str]) -> String {
    let mut out = String::new();
    for key in keys {
        let value = attr(el, key).or_else(|| (*key == "storage").then(|| attr(el, "metatype")).flatten());
        let Some(value) = value.map(|v| normalize(&v)) else { continue };
        let default = match *key {
            "minsize" => "0",
            "maxsize" => "2147483647",
            _ => "",
        };
        if el.get_name() == "datatype" && value == default {
            continue;
        }
        out.push_str(&format!("[{key}={value}]"));
    }
    out
}

fn normalize(text: &str) -> String {
    parse_number(text).map_or_else(|| text.to_string(), |n| n.to_string())
}

fn parse_number(text: &str) -> Option<i64> {
    match text.strip_prefix("0x") {
        Some(hex) => i64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

/// Jaccard similarity of two feature sets.
fn similarity(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let union = a.union(b).count();
    if union == 0 {
        return 0.0;
    }
    a.intersection(b).count() as f64 / union as f64
}

#[cfg(test)]
mod tests;
