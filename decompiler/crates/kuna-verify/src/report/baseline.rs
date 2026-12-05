//! The corpus baseline (`docs/baseline-verify.json`): each datatest file's
//! verdict classes in script order, and how a run compares with it.
//!
//! A class leaves out what varies without the verdict changing: a `DIFFERS`
//! run and its values, an `UNKNOWN` address. A `DIFFERS` keeps where it first
//! differs (`DIFFERS(return)`, `DIFFERS(call at 0x10 to 0x20)`), so a function
//! that differs elsewhere than it did is listed. It keeps an `AGREES` run count,
//! so a function that agrees on at most half the runs it agreed on is lost
//! coverage; a smaller change in the count is not reported. Rows pair by function and
//! occurrence, so a file whose function list changed is still compared. A
//! function that now differs where it did not, a new function that differs,
//! or a file that can no longer be checked is a regression; lost coverage is a
//! warning; every other change is reported so the baseline can be re-recorded.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::report::Row;

/// Per file, `(function, class)` in the order the script decompiles them; a
/// file that could not be checked has the class `ERROR` alone.
pub type Baseline = BTreeMap<String, Vec<(String, String)>>;

pub const ERROR: &str = "ERROR";
const VERSION: u64 = 1;

/// What the baseline records of a verdict.
pub fn class(r: &Row) -> String {
    match r.class.as_str() {
        "AGREES" => r.label.clone(),
        "DIFFERS" => format!("DIFFERS({})", first_difference(r)),
        "UNKNOWN" | "SKIPPED" => format!("{})", r.reason().unwrap_or_else(|| r.class.clone())),
        _ => r.label.clone(),
    }
}

/// Where a run first differs, without values: `return`, `unassigned` (kuna's
/// result reads something its C never assigns), or its first differing line
/// up to the first `:`.
fn first_difference(r: &Row) -> String {
    let skip = ["contract", "input", "note", "trace"];
    let line = r.lines.iter().map(|l| l.trim()).find(|l| !skip.iter().any(|p| l.starts_with(p)));
    match line {
        Some(l) if l.starts_with("machine ") || l.starts_with("kuna ") => "return".into(),
        Some(l) if l.starts_with("kuna's result depends") => "unassigned".into(),
        Some(l) => l.split(':').next().unwrap_or(l).trim().chars().take(80).collect(),
        None => "?".into(),
    }
}

fn differs(k: &str) -> bool {
    k == "DIFFERS" || k.starts_with("DIFFERS(")
}

/// One line per file, sorted, so a re-recorded baseline diffs by file.
pub fn render(b: &Baseline) -> String {
    let mut s = format!("{{\n  \"version\": {VERSION},\n  \"files\": {{\n");
    for (k, (file, rows)) in b.iter().enumerate() {
        let items: Vec<_> = rows.iter().map(|(f, c)| serde_json::json!({"function": f, "verdict": c})).collect();
        let sep = if k + 1 == b.len() { "" } else { "," };
        s.push_str(&format!("    {}: {}{sep}\n", Value::from(file.as_str()), Value::from(items)));
    }
    s.push_str("  }\n}\n");
    s
}

/// `name class`, where a name may hold spaces (`-[A b:]`) and so may the
/// reason of an `UNKNOWN`, `SKIPPED` or `DIVERGES` class (`UNKNOWN(no switch row)`).
fn split_row(r: &str) -> Option<(&str, &str)> {
    let tagged = r.ends_with(')').then(|| [" UNKNOWN(", " SKIPPED(", " DIVERGES(", " AGREES("].iter().filter_map(|t| r.rfind(t)).max()).flatten();
    match tagged {
        Some(i) => Some((&r[..i], &r[i + 1..])),
        None => r.rsplit_once(' '),
    }
}

pub fn parse(text: &str) -> Result<Baseline, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let root = v.as_object().ok_or("the baseline is not a JSON object")?;
    let versioned = root.contains_key("version");
    let files = if versioned {
        if root["version"].as_u64() != Some(VERSION) {
            return Err(format!("unsupported baseline version {}", root["version"]));
        }
        root.get("files").and_then(Value::as_object).ok_or("the baseline has no files object")?
    } else {
        root
    };
    let mut b = Baseline::new();
    for (file, rows) in files {
        let rows = rows.as_array().ok_or_else(|| format!("{file}: not an array"))?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let (f, c) = if versioned {
                let f = r.get("function").and_then(Value::as_str).ok_or_else(|| format!("{file}: no function in {r}"))?;
                let c = r.get("verdict").and_then(Value::as_str).ok_or_else(|| format!("{file}: no verdict in {r}"))?;
                (f, c)
            } else {
                let r = r.as_str().ok_or_else(|| format!("{file}: not a string: {r}"))?;
                split_row(r).ok_or_else(|| format!("{file}: no class in {r:?}"))?
            };
            out.push((f.to_string(), c.to_string()));
        }
        b.insert(file.clone(), out);
    }
    Ok(b)
}

#[derive(Default, Debug)]
pub struct Changes {
    /// A function that now differs, a new function that differs, or a file
    /// that can no longer be checked.
    pub regressions: Vec<String>,
    /// Coverage lost without a new difference: a function that agreed and no
    /// longer does, a function or file the baseline has that was not checked.
    pub lost: Vec<String>,
    /// Every other change, a function that no longer differs among them.
    pub other: Vec<String>,
    /// Functions that agree, and functions in all, in the baseline and now.
    pub agreed: (usize, usize),
    pub functions: (usize, usize),
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.regressions.is_empty() && self.lost.is_empty() && self.other.is_empty()
    }
}

/// Each row keyed by its function and how many times the file decompiled that
/// function before it, so a function decompiled again under other options
/// pairs with its own earlier verdict.
fn keyed(rows: &[(String, String)]) -> Vec<((String, usize), String)> {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    rows.iter()
        .map(|(f, c)| {
            let n = seen.entry(f.as_str()).or_default();
            *n += 1;
            ((f.clone(), *n), c.clone())
        })
        .collect()
}

fn name((f, n): &(String, usize)) -> String {
    if *n == 1 { f.clone() } else { format!("{f} (decompile {n})") }
}

/// `UNKNOWN` reasons that stand for a difference the check found but traced
/// to a guess: one appearing where a function agreed is a regression, since a
/// guess elsewhere in a run must not let a real difference pass the gate.
const DIFFERENCE_REASONS: [&str; 5] = ["prototype-suspect", "guessed-callee", "uninitialized-local", "assumed-domain", "abi-violation"];

fn found_difference(k: &str) -> bool {
    k.strip_prefix("UNKNOWN(").is_some_and(|r| DIFFERENCE_REASONS.iter().any(|d| r.starts_with(d)))
}

/// Whether a class is an agreement, and over how many runs when it says.
fn agrees(k: &str) -> Option<Option<u32>> {
    if k == "AGREES" {
        return Some(None);
    }
    k.strip_prefix("AGREES(").and_then(|r| r.strip_suffix(')')).map(|n| n.parse().ok())
}

pub fn compare(base: &Baseline, now: &Baseline) -> Changes {
    let mut c = Changes::default();
    let count = |b: &Baseline| {
        let rows = b.values().flatten();
        (rows.clone().filter(|(_, k)| agrees(k).is_some()).count(), rows.count())
    };
    let (was_agreed, was_all) = count(base);
    let (now_agreed, now_all) = count(now);
    c.agreed = (was_agreed, now_agreed);
    c.functions = (was_all, now_all);
    for (file, rows) in now {
        let Some(was) = base.get(file) else {
            for (f, k) in rows.iter().filter(|(_, k)| differs(k) || k == ERROR) {
                c.regressions.push(format!("{file} {f}: not in the baseline, {k}"));
            }
            c.other.push(format!("{file}: not in the baseline"));
            continue;
        };
        let was = keyed(was);
        let rows = keyed(rows);
        let old: BTreeMap<_, _> = was.iter().cloned().collect();
        let new: BTreeMap<_, _> = rows.iter().cloned().collect();
        for (key, k) in &rows {
            let f = name(key);
            let Some(o) = old.get(key) else {
                let line = format!("{file} {f}: not in the baseline, {k}");
                if differs(k) || k == ERROR {
                    c.regressions.push(line);
                } else {
                    c.other.push(line);
                }
                continue;
            };
            if o == k {
                continue;
            }
            let line = format!("{file} {f}: {o} -> {k}");
            if let (Some(was), Some(is)) = (agrees(o), agrees(k)) {
                if let (Some(was), Some(is)) = (was, is) {
                    if is.saturating_mul(2) <= was {
                        c.lost.push(format!("{line}, at most half the runs"));
                    }
                }
                continue;
            }
            if differs(o) && differs(k) {
                c.other.push(line);
            } else if differs(k) || k == ERROR || (agrees(o).is_some() && found_difference(k)) {
                c.regressions.push(line);
            } else if agrees(o).is_some() {
                c.lost.push(line);
            } else {
                c.other.push(line);
            }
        }
        for (key, k) in was.iter().filter(|(key, _)| !new.contains_key(key)) {
            let line = format!("{file} {}: {k}, no longer decompiled", name(key));
            if agrees(k).is_some() {
                c.lost.push(line);
            } else {
                c.other.push(line);
            }
        }
    }
    for file in base.keys().filter(|f| !now.contains_key(*f)) {
        c.lost.push(format!("{file}: in the baseline, not checked"));
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(entries: &[(&str, &[(&str, &str)])]) -> Baseline {
        entries
            .iter()
            .map(|(f, rows)| (f.to_string(), rows.iter().map(|(a, c)| (a.to_string(), c.to_string())).collect()))
            .collect()
    }

    #[test]
    fn render_round_trips() {
        let x = b(&[
            ("t/a.xml", &[("f", "AGREES"), ("g g", "UNKNOWN(budget)"), ("h", "UNKNOWN(no switch row)"), ("-[A b:]", "UNKNOWN(no switch row)")]),
            ("t/b.xml", &[("", ERROR)]),
        ]);
        assert_eq!(parse(&render(&x)).unwrap(), x);
    }

    #[test]
    fn structured_rows_preserve_verdict_tokens_in_names_and_reasons() {
        let x = b(&[("f.xml", &[
            ("f UNKNOWN(budget)", "UNKNOWN(replay included AGREES(7))"),
            ("f UNKNOWN(budget)", "DIVERGES(explanation contains SKIPPED(proof))"),
        ])]);
        assert_eq!(parse(&render(&x)).unwrap(), x);
        assert_eq!(parse(r#"{"f.xml":["-[A b:] UNKNOWN(no switch row)"," ERROR"]}"#).unwrap(),
            b(&[("f.xml", &[("-[A b:]", "UNKNOWN(no switch row)"), ("", ERROR)])]));
        assert!(parse(r#"{"version":2,"files":{}}"#).is_err());
    }

    #[test]
    fn only_a_new_difference_is_a_regression() {
        let base = b(&[("a", &[("f", "AGREES"), ("g", "DIFFERS"), ("h", "AGREES"), ("i", "UNKNOWN(budget)")])]);
        let now = b(&[("a", &[("f", "DIFFERS"), ("g", "AGREES"), ("h", "UNKNOWN(budget)"), ("i", "UNKNOWN(budget)")])]);
        let c = compare(&base, &now);
        assert_eq!(c.regressions, ["a f: AGREES -> DIFFERS"]);
        assert_eq!(c.lost, ["a h: AGREES -> UNKNOWN(budget)"]);
        assert_eq!(c.other, ["a g: DIFFERS -> AGREES"]);
        assert!(compare(&base, &base).is_empty());
    }

    #[test]
    fn a_file_that_fails_or_changes_its_functions() {
        let base = b(&[("a", &[("f", "AGREES")]), ("b", &[("f", "AGREES")])]);
        let now = b(&[("a", &[("", ERROR)]), ("c", &[("f", "AGREES")])]);
        let c = compare(&base, &now);
        assert_eq!(c.regressions, ["a : not in the baseline, ERROR"]);
        assert_eq!(c.lost, ["a f: AGREES, no longer decompiled", "b: in the baseline, not checked"]);
        assert_eq!(c.other, ["c: not in the baseline"]);
    }

    /// A changed function list still compares the functions both have, and a
    /// new function that differs is a regression even where an old one already
    /// differed.
    #[test]
    fn a_changed_function_list_is_compared_by_name() {
        let base = b(&[("a", &[("f", "DIFFERS"), ("g", "AGREES")])]);
        let now = b(&[("a", &[("f", "DIFFERS"), ("h", "DIFFERS")])]);
        let c = compare(&base, &now);
        assert_eq!(c.regressions, ["a h: not in the baseline, DIFFERS"]);
        assert_eq!(c.lost, ["a g: AGREES, no longer decompiled"]);
        assert_eq!((c.agreed, c.functions), ((1, 0), (2, 2)));
    }

    /// An agreement over far fewer runs is lost coverage; a small change in the
    /// count, or a count against an old class without one, is not reported.
    #[test]
    fn an_agreement_over_far_fewer_runs_is_lost_coverage() {
        let base = b(&[("a", &[("f", "AGREES(256)"), ("g", "AGREES(256)"), ("h", "AGREES")])]);
        let now = b(&[("a", &[("f", "AGREES(1)"), ("g", "AGREES(250)"), ("h", "AGREES(3)")])]);
        let c = compare(&base, &now);
        assert_eq!(c.lost, ["a f: AGREES(256) -> AGREES(1), at most half the runs"]);
        assert!(c.regressions.is_empty() && c.other.is_empty());
        assert_eq!(c.agreed, (3, 3));
        assert_eq!(parse(&render(&now)).unwrap(), now);
    }

    /// Half the runs is already lost coverage.
    #[test]
    fn an_agreement_over_half_the_runs_is_lost_coverage() {
        let base = b(&[("a", &[("f", "AGREES(256)"), ("g", "AGREES(256)")])]);
        let now = b(&[("a", &[("f", "AGREES(128)"), ("g", "AGREES(129)")])]);
        assert_eq!(compare(&base, &now).lost, ["a f: AGREES(256) -> AGREES(128), at most half the runs"]);
    }

    /// A function that still differs, but somewhere else, is listed and does
    /// not fail; one that newly differs fails whatever the place.
    #[test]
    fn a_difference_that_moves_is_listed() {
        let base = b(&[("a", &[("f", "DIFFERS(return)"), ("g", "DIFFERS"), ("h", "AGREES(256)"), ("i", "DIFFERS(return)")])]);
        let now = b(&[("a", &[("f", "DIFFERS(call at 0x10 to 0x20)"), ("g", "DIFFERS(return)"), ("h", "DIFFERS(memory at exit)"), ("i", "DIFFERS(return)")])]);
        let c = compare(&base, &now);
        assert_eq!(c.regressions, ["a h: AGREES(256) -> DIFFERS(memory at exit)"]);
        assert_eq!(c.other, ["a f: DIFFERS(return) -> DIFFERS(call at 0x10 to 0x20)", "a g: DIFFERS -> DIFFERS(return)"]);
        assert!(c.lost.is_empty());
    }

    #[test]
    fn a_difference_is_recorded_by_where_it_first_differs() {
        let row = |lines: &[&str]| Row {
            function: "f".into(), class: "DIFFERS".into(), label: "DIFFERS".into(), run: Some((0, 256)),
            lines: lines.iter().map(|l| l.to_string()).collect(), suspects: Vec::new(), ms: 0.0, concolic: None,
        };
        assert_eq!(class(&row(&["input    a0=0x1 (RDI)", "machine  RAX = 0x2", "kuna     int8 f(int8 a0) = 0x3"])), "DIFFERS(return)");
        assert_eq!(class(&row(&["contract int f(int)", "input    a0=0x1", "call 1 at 0x18000c005: the machine calls 0x18000c020, kuna calls 0x10000"])), "DIFFERS(call 1 at 0x18000c005)");
        assert_eq!(class(&row(&["input    a0=0x1", "memory at exit: ram:0x6: machine 0x07, kuna 0x0f (4 bytes differ)"])), "DIFFERS(memory at exit)");
        assert_eq!(class(&row(&["input    a0=0x1", "kuna's result depends on a call's output register it never connects, which its C never assigns: 0x1"])), "DIFFERS(unassigned)");
    }

    /// A function that agreed and now has a difference the check traces to a
    /// guess fails the gate; one that runs out of budget only loses coverage.
    #[test]
    fn a_difference_traced_to_a_guess_is_a_regression() {
        let base = b(&[("a", &[("f", "AGREES(256)"), ("g", "AGREES(256)")])]);
        let now = b(&[("a", &[("f", "UNKNOWN(prototype-suspect)"), ("g", "UNKNOWN(budget)")])]);
        let c = compare(&base, &now);
        assert_eq!(c.regressions, ["a f: AGREES(256) -> UNKNOWN(prototype-suspect)"]);
        assert_eq!(c.lost, ["a g: AGREES(256) -> UNKNOWN(budget)"]);
    }

    /// A function decompiled twice pairs each decompile with its own.
    #[test]
    fn a_function_decompiled_twice_pairs_by_occurrence() {
        let base = b(&[("a", &[("f", "DIFFERS"), ("f", "AGREES")])]);
        let now = b(&[("a", &[("g", "AGREES"), ("f", "DIFFERS"), ("f", "DIFFERS")])]);
        let c = compare(&base, &now);
        assert_eq!(c.regressions, ["a f (decompile 2): AGREES -> DIFFERS"]);
        assert_eq!(c.other, ["a g: not in the baseline, AGREES"]);
    }
}
