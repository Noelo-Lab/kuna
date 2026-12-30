//! Catalog byte-compatibility gate (ADR 0006, item w4-kuna-p0-pack).
//!
//! The catalog JSON emitter (`kuna_phases::emit_catalog_json`) must keep
//! `kuna_console.cc kunaEmitSettableJson`'s byte format: `tests/stages/kuna-catalog.xml`
//! string-matches the raw emitter output, and `python -m kuna.catalog` parses it, so any
//! drift in key order, spacing, separators, pipe-splitting, the conditional `current`
//! field, or escaping would silently break the LLM control surface.
//!
//! ## What is compared
//!
//! The full catalog must be exactly `[\n`, one row per registry entry in registry
//! order joined by `,\n`, and `\n]\n`, with each row the bytes of
//! `phase catalog <option>`. Every row is pinned by
//! `tests/fixtures/phase_catalog_rows.json`: the rows captured verbatim with **no
//! program loaded** (so `kunaLiveValue` returns `""` and no `current` field is present),
//! one per line, sorted by option name. A row that changes, appears or disappears fails
//! here, including a row deleted together with its dispatch arm. Because the capture is
//! sorted rather than in registry order, two branches that each add an option touch
//! different lines unless their names are neighbours. Recapture it with the
//! `openfile write` trick (console prompts never pollute the bytes):
//!
//! ```sh
//! printf 'openfile write /tmp/cap.json\nphase catalog\nclosefile\nquit\n' \
//!   | decompiler/target/release/decomp_dbg -s "$PWD/specs" >/dev/null 2>&1
//! grep '^  {' /tmp/cap.json | sed 's/},$/}/' | LC_ALL=C sort \
//!   > decompiler/crates/kuna-decomp/tests/fixtures/phase_catalog_rows.json
//! ```

use std::collections::BTreeSet;

use kuna_decomp::kuna_phases::{
    emit_catalog_json, emit_catalog_json_one, kuna_num_settables, kuna_settable_by_index,
    lookup_settable,
};

/// Captured `phase catalog` rows (no program loaded -> no `current`), sorted, one per line.
const FIXTURE: &str = include_str!("fixtures/phase_catalog_rows.json");

fn rows() -> Vec<String> {
    (0..kuna_num_settables())
        .map(|i| {
            let st = kuna_settable_by_index(i);
            let one = emit_catalog_json_one(st.option, None).expect("known option");
            assert!(one.starts_with("  {\"option\": "), "{}", st.option);
            assert!(one.ends_with("}\n"), "{}", st.option);
            one.trim_end_matches('\n').to_string()
        })
        .collect()
}

/// The option name a captured row starts with.
fn option_of(row: &str) -> &str {
    let rest = row.strip_prefix("  {\"option\": \"").expect("row starts with its option");
    &rest[..rest.find('"').expect("option name is quoted")]
}

#[test]
fn full_catalog_is_every_row_in_registry_order() {
    let full = emit_catalog_json(|_| None);
    assert_eq!(full, format!("[\n{}\n]\n", rows().join(",\n")));
}

#[test]
fn every_row_matches_its_capture() {
    let emitted = rows();
    let emitted_set: BTreeSet<&str> = emitted.iter().map(String::as_str).collect();
    let captured: BTreeSet<&str> = FIXTURE.lines().collect();
    let emitted_names: BTreeSet<&str> = emitted_set.iter().map(|r| option_of(r)).collect();
    let captured_names: BTreeSet<&str> = captured.iter().map(|r| option_of(r)).collect();

    let removed: Vec<_> = captured_names.difference(&emitted_names).collect();
    assert!(removed.is_empty(), "captured options with no registry row: {removed:?}");
    let added: Vec<_> = emitted_names.difference(&captured_names).collect();
    assert!(added.is_empty(), "registry rows missing from the capture (recapture it): {added:?}");
    for row in emitted_set.difference(&captured) {
        panic!("row drifted from its capture (recapture it if intended):\n{row}");
    }
    assert_eq!(FIXTURE.lines().count(), captured.len(), "a row is captured twice");
}

#[test]
fn capture_is_sorted_by_option_name() {
    let names: Vec<&str> = FIXTURE.lines().map(option_of).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted, "keep phase_catalog_rows.json sorted (LC_ALL=C sort)");
}

#[test]
fn fixture_has_no_current_field() {
    // Documents the comparison contract: the captured form has no live values.
    assert!(
        !FIXTURE.contains("\"current\""),
        "fixture must be the no-program (no `current`) form"
    );
}

#[test]
fn every_row_carries_the_tier_and_symptoms_fields() {
    let full = emit_catalog_json(|_| None);
    for key in ["\"option\": ", "\"tier\": ", "\"symptoms\": "] {
        assert_eq!(full.matches(key).count(), kuna_num_settables(), "{key}");
    }
}

#[test]
fn unknown_single_settable_is_none() {
    // C++ throws IfaceExecutionError for an unknown option; the port returns None.
    assert!(emit_catalog_json_one("not-a-real-option", None).is_none());
    assert!(lookup_settable("not-a-real-option").is_none());
}
