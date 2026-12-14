//! `--boundaries` — a caller's function map that replaces discovery inside it
//! (issue #1971).
//!
//! ```text
//!   --boundaries 0x1400-0x1480[=name]   --boundaries @map.txt   --boundaries @-
//!   --strict-boundaries
//! ```
//!
//! A `--define-function` declaration is layered on discovery: every entry
//! discovery found stays, including one inside the declared extent. A pipeline
//! that already holds an authoritative map (a loader table, a symbol file) needs
//! the opposite contract: each listed range is one whole function, exactly, and
//! nothing discovery finds inside it is a function. Discovery still runs outside
//! the ranges, so a map that misses a function does not lose it, and
//! `--strict-boundaries` turns those extra starts into report warnings instead,
//! so the inventory is the map and the pipeline can measure what it missed.
//!
//! A line is a `--define-function` declaration that states its extent
//! (`START-END` or `START+SIZE`, then optionally `=NAME`). The two-column
//! `START END` / `START SIZE` table form is refused with both spellings named,
//! because the second column is ambiguous. Each range is declared as
//! `--define-function` declares it; the engine half is
//! `kuna_console::engine::ConsoleProgram::set_exact_boundaries`.

use kuna_console::engine::{BoundaryReport, ConsoleProgram};

use crate::funcdecl::FuncDecl;
use crate::jsonfmt::Json;
use crate::listfile::{ListReader, Listed};

/// How many conflicts a refused map lists, and how many dropped starts the
/// stderr warning names.
const LISTED: usize = 10;

/// Parse one `--boundaries` value: a range, `@FILE` or `@-`.
pub(crate) fn parse_flag(lists: &mut ListReader, value: &str) -> Result<Vec<FuncDecl>, String> {
    let specs = match lists.read("--boundaries", value)? {
        Listed::Inline(range) => vec![kuna_console::assertsyntax::parse_boundary_spec(range).map_err(|e| {
            // A file is `@FILE` and standard input `@-`, as for `--addr`.
            if range == "-" || std::path::Path::new(range).is_file() {
                format!("{e}\nto read the ranges from {range:?}, write --boundaries @{range}")
            } else {
                e
            }
        })?],
        Listed::File { source, entries } => kuna_console::assertsyntax::parse_boundary_lines(
            &source,
            entries.iter().map(|(line, entry)| (*line, entry.as_str())),
        )?,
    };
    Ok(specs
        .into_iter()
        .map(|spec| FuncDecl { start: spec.start, end: spec.end, name: spec.name })
        .collect())
}

/// Sort the ranges and collapse exact repeats, then refuse a map that cannot be
/// honored: two ranges that overlap, or a `--define-function` start strictly
/// inside a range. Like a file that does not parse, a refused map applies nothing.
pub(crate) fn validate(ranges: &mut Vec<FuncDecl>, decls: &[FuncDecl]) -> Result<(), String> {
    ranges.sort_by(|a, b| (a.start, a.end, &a.name).cmp(&(b.start, b.end, &b.name)));
    ranges.dedup();
    let mut conflicts = Vec::new();
    let mut widest: Option<&FuncDecl> = None;
    for range in ranges.iter() {
        if let Some(prior) = widest {
            if range.start < end_of(prior) {
                conflicts.push(format!("  {} overlaps {}", prior.flag_value(), range.flag_value()));
            }
        }
        if widest.is_none_or(|prior| end_of(range) > end_of(prior)) {
            widest = Some(range);
        }
    }
    for decl in decls {
        if let Some(range) = holding(ranges, decl.start) {
            conflicts.push(format!(
                "  --define-function {} lies inside {}",
                decl.flag_value(),
                range.flag_value()
            ));
        }
    }
    if conflicts.is_empty() {
        return Ok(());
    }
    let count = conflicts.len();
    let mut msg = format!(
        "--boundaries: {count} conflict{} in the map, so none of it was applied:",
        if count == 1 { "" } else { "s" }
    );
    for line in conflicts.iter().take(LISTED) {
        msg.push('\n');
        msg.push_str(line);
    }
    if count > LISTED {
        msg.push_str(&format!("\n  ... and {} more", count - LISTED));
    }
    msg.push_str("\neach range is one whole function, so no two may share a byte");
    Err(msg)
}

fn end_of(range: &FuncDecl) -> u64 {
    range.end.expect("a --boundaries range states its end")
}

/// The range of the sorted, disjoint `ranges` that `vma` lies strictly inside.
fn holding(ranges: &[FuncDecl], vma: u64) -> Option<&FuncDecl> {
    let at = ranges.partition_point(|range| range.start <= vma);
    let range = ranges.get(at.checked_sub(1)?)?;
    (range.start < vma && vma < end_of(range)).then_some(range)
}

/// Hand the ranges to the engine before the analysis commit, in engine
/// coordinates, so the commit can drop the discovered starts they exclude.
pub(crate) fn install(prog: &mut ConsoleProgram, ranges: &[FuncDecl], strict: bool) -> Result<(), String> {
    if ranges.is_empty() {
        return Ok(());
    }
    let mut engine = Vec::with_capacity(ranges.len());
    for range in ranges {
        let convert = |vma: u64| {
            prog.input_code_offset(vma)
                .map_err(|e| format!("--boundaries {}: {}", range.flag_value(), e.explain()))
        };
        engine.push((convert(range.start)?, convert(end_of(range))?));
    }
    prog.set_exact_boundaries(&engine, strict);
    Ok(())
}

/// After the commit: declare each range, then sweep the inventory.
pub(crate) fn apply(prog: &mut ConsoleProgram, ranges: &[FuncDecl]) -> Result<(), String> {
    if ranges.is_empty() {
        return Ok(());
    }
    crate::funcdecl::apply(prog, ranges).map_err(|e| e.replacen("--define-function", "--boundaries", 1))?;
    prog.apply_exact_boundaries();
    Ok(())
}

/// One `warnings` entry per start `--strict-boundaries` dropped outside every
/// range; empty when the run was not strict.
pub(crate) fn warnings(report: &BoundaryReport, display: &dyn Fn(u64) -> u64) -> Vec<String> {
    if !report.strict {
        return Vec::new();
    }
    report
        .unlisted
        .iter()
        .map(|(vma, name)| {
            let at = display(*vma);
            match name {
                Some(name) => format!(
                    "0x{at:x} {name}: an entry outside every --boundaries range; dropped by --strict-boundaries"
                ),
                None => format!(
                    "0x{at:x}: a start discovery found outside every --boundaries range; dropped by --strict-boundaries"
                ),
            }
        })
        .collect()
}

/// The document's `boundaries` object: how many ranges were listed, how many
/// starts inside them were dropped, and how many entries lie outside them.
pub(crate) fn json(report: &BoundaryReport) -> Json {
    let num = |n: usize| Json::Number(n.to_string());
    Json::Object(vec![
        ("ranges".into(), num(report.ranges)),
        ("dropped_inside".into(), num(report.inside)),
        ("unlisted".into(), num(report.unlisted.len())),
        ("strict".into(), Json::Bool(report.strict)),
    ])
}

/// The one stderr line a strict run prints when it dropped anything.
pub(crate) fn warn(prog: &ConsoleProgram, binary: &str) {
    let Some(report) = prog.boundary_report() else { return };
    if !report.strict || report.unlisted.is_empty() {
        return;
    }
    let count = report.unlisted.len();
    let shown: Vec<String> = report
        .unlisted
        .iter()
        .take(LISTED)
        .map(|(vma, _)| format!("0x{:x}", prog.output_code_offset(*vma)))
        .collect();
    let more = if count > LISTED { format!(" and {} more", count - LISTED) } else { String::new() };
    kuna_base::notes::say_once(
        binary,
        &format!(
            "warning: --strict-boundaries dropped {count} function start{} outside every --boundaries range: {}{more}; a --json report lists each in `warnings`",
            if count == 1 { "" } else { "s" },
            shown.join(", ")
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(start: u64, end: u64) -> FuncDecl {
        FuncDecl { start, end: Some(end), name: None }
    }

    #[test]
    fn repeats_collapse_and_ranges_sort() {
        let mut ranges = vec![range(0x2000, 0x2010), range(0x1000, 0x1010), range(0x2000, 0x2010)];
        validate(&mut ranges, &[]).expect("disjoint");
        assert_eq!(ranges, vec![range(0x1000, 0x1010), range(0x2000, 0x2010)]);
    }

    #[test]
    fn adjacent_ranges_do_not_overlap() {
        let mut ranges = vec![range(0x1000, 0x1010), range(0x1010, 0x1011)];
        validate(&mut ranges, &[]).expect("adjacent ranges share no byte");
    }

    #[test]
    fn an_overlap_past_the_next_range_is_found() {
        let mut ranges = vec![range(0x1000, 0x1100), range(0x1010, 0x1020), range(0x1080, 0x1090)];
        let err = validate(&mut ranges, &[]).unwrap_err();
        assert!(err.starts_with("--boundaries: 2 conflicts in the map"), "{err}");
        assert!(err.contains("0x1000-0x1100 overlaps 0x1080-0x1090"), "{err}");
    }

    #[test]
    fn a_declared_start_inside_a_range_is_refused() {
        let mut ranges = vec![range(0x1000, 0x1040)];
        let inside = FuncDecl { start: 0x1010, end: None, name: Some("helper".into()) };
        let at_start = FuncDecl { start: 0x1000, end: None, name: Some("named".into()) };
        let err = validate(&mut ranges, &[inside, at_start.clone()]).unwrap_err();
        assert!(err.contains("--define-function 0x1010=helper lies inside 0x1000-0x1040"), "{err}");
        validate(&mut ranges, &[at_start]).expect("a declaration at a listed start names it");
    }
}
