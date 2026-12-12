//! Tier L's `step` on a datatest image of a target whose registers live in
//! memory (classic AVR maps `R0`-`R31` at data addresses 0-31).

use std::path::PathBuf;

use kuna_verify::step::{registers, run, Options};
use serde_json::Value;

fn cases(regs: &[&str], flags: &[&str], decode: bool) -> Vec<Value> {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap();
    let specs = vec![repo.join("specs").to_string_lossy().into_owned()];
    let path = repo.join("tests/stages/kuna-bejoin-avr.xml");
    let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let opts = Options { seed: 1, states: 2, per_form: 1, limit: 4, sweep: 4096, canonical: false, decode };
    let mut out = Vec::new();
    kuna_verify::session::with_program(&path.to_string_lossy(), &[], &specs, |prog| {
        let regs = registers(prog, &names(regs), &names(flags)).unwrap();
        run(prog, &regs, &opts, |v| out.push(v)).unwrap();
    })
    .unwrap();
    out
}

#[test]
fn decode_lists_the_sweep_in_address_order() {
    let got: Vec<_> = cases(&[], &[], true)
        .iter()
        .map(|c| (c["addr"].as_str().unwrap().to_string(), c["bytes"].as_str().unwrap().to_string(), c["mnemonic"].as_str().unwrap().to_string()))
        .collect();
    let want = [("0x0", "9195", "neg"), ("0x2", "8195", "neg"), ("0x4", "9109", "sbc"), ("0x6", "0895", "ret")];
    assert_eq!(got, want.map(|(a, b, m)| (a.to_string(), b.to_string(), m.to_string())));
}

#[test]
fn a_register_mapped_in_memory_is_set_and_read_back_not_written() {
    let all = cases(&["R24", "R25"], &["Cflg"], false);
    let neg: Vec<_> = all.iter().filter(|c| c["asm"] == "neg R25").collect();
    assert!(!neg.is_empty(), "{all:?}");
    for c in neg {
        let r = |side: &str| u8::from_str_radix(c[side]["R25"].as_str().unwrap().trim_start_matches("0x"), 16).unwrap();
        assert_eq!(r("out"), r("in").wrapping_neg(), "{c}");
        assert_eq!(c["writes"], serde_json::json!({}), "{c}");
        assert_eq!(c["reads"], serde_json::json!({}), "{c}");
    }
}
