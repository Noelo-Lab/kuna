use std::collections::BTreeSet;
use std::path::Path;

use super::{SlotBarrierMode, BARRIERS};

fn declared(dir: &Path, names: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("spec directory entry").path();
        if path.is_dir() {
            declared(&path, names);
        } else if path.extension().is_some_and(|x| x == "sinc" || x == "slaspec") {
            let text = std::fs::read(&path).expect("spec source");
            for line in String::from_utf8_lossy(&text).lines() {
                let line = line.split('#').next().unwrap_or("");
                if let Some(rest) = line.trim_start().strip_prefix("define pcodeop") {
                    names.extend(rest.split(';').next().map(|name| name.trim().to_string()));
                }
            }
        }
    }
}

/// A name no spec declares would guard nothing.
#[test]
fn every_barrier_is_a_user_operation_of_some_spec() {
    let specs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../specs/Ghidra/Processors");
    let mut names = BTreeSet::new();
    declared(&specs, &mut names);
    let listed: Vec<&str> = BARRIERS.iter().flat_map(|(_, names)| names.iter().copied()).collect();
    let missing: Vec<_> = listed.iter().filter(|name| !names.contains(**name)).collect();
    assert!(missing.is_empty(), "declared by no spec: {missing:?}");
    let unique: BTreeSet<_> = listed.iter().collect();
    assert_eq!(unique.len(), listed.len(), "a barrier is listed twice");
}

#[test]
fn values_parse_to_themselves() {
    for value in ["off", "sync", "poll"] {
        assert_eq!(SlotBarrierMode::parse(value).expect(value).0.as_str(), value);
    }
    assert!(SlotBarrierMode::parse("on").is_err());
}
