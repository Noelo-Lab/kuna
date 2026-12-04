//! A GOT slot reached through an address the code computes from its own
//! location is referenced by the load that reads it.

use crate::common;
use object::{Object, ObjectSymbol, ObjectSymbolTable};
use serde_json::Value;
use std::collections::BTreeMap;

const BUILDS: [&str; 2] = ["gotslot_arm_clang.so", "gotslot_thumb_clang.so"];

fn rows(image: &str, args: &[&str]) -> Vec<Value> {
    let image = common::fixture(image);
    let mut argv = vec!["xrefs", image.as_str()];
    argv.extend(args);
    argv.push("--json");
    let (stdout, stderr, status) = common::run_kuna(&argv);
    assert_eq!(status, 0, "{argv:?}\n{stderr}\n{stdout}");
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    doc["xrefs"].as_array().unwrap().clone()
}

/// The slot each dynamic relocation fills, by the symbol it names.
fn slots(image: &str) -> BTreeMap<String, u64> {
    let bytes = std::fs::read(common::fixture(image)).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let mut out = BTreeMap::new();
    for (at, reloc) in file.dynamic_relocations().unwrap() {
        if let object::RelocationTarget::Symbol(index) = reloc.target() {
            let name = file.dynamic_symbol_table().unwrap().symbol_by_index(index).unwrap().name().unwrap().to_owned();
            out.entry(name).or_insert(at);
        }
    }
    out
}

fn symbol(image: &str, name: &str) -> u64 {
    let bytes = std::fs::read(common::fixture(image)).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    file.symbols().find(|s| s.name() == Ok(name)).unwrap_or_else(|| panic!("{name} in {image}")).address()
}

/// The functions that reference `to` and how, in address order.
fn readers(image: &str, to: u64) -> Vec<(String, String)> {
    rows(image, &["--to", &format!("{to:#x}"), "--kind", "read,write"])
        .iter()
        .map(|r| (r["from_function"]["name"].as_str().unwrap().to_owned(), r["kind"].as_str().unwrap().to_owned()))
        .collect()
}

/// The data addresses `function` reads or writes outside its own literal pool.
fn accesses(image: &str, function: &str) -> Vec<(u64, String)> {
    let entry = symbol(image, function) & !1;
    rows(image, &["--from", function, "--kind", "read,write"])
        .iter()
        .map(|r| (r["to_address"].as_u64().unwrap(), r["kind"].as_str().unwrap().to_owned()))
        .filter(|&(to, _)| to < entry || to >= entry + 0x40)
        .collect()
}

fn read(function: &str) -> (String, String) {
    (function.to_owned(), "read".to_owned())
}

#[test]
fn every_load_of_a_slot_is_a_read_of_it() {
    for image in BUILDS {
        let slots = slots(image);
        assert_eq!(readers(image, slots["shared_count"]), [read("read_shared"), read("write_shared"), read("twice")], "{image}");
        assert_eq!(readers(image, slots["own_count"]), [read("read_own"), read("twice")], "{image}");
        assert_eq!(readers(image, slots["handler"]), [read("through_handler")], "{image}");
    }
}

#[test]
fn the_store_through_an_imports_slot_writes_nothing_the_image_maps() {
    for image in BUILDS {
        let slot = slots(image)["shared_count"];
        assert_eq!(accesses(image, "write_shared"), [(slot, "read".to_owned())], "{image}");
    }
}

#[test]
fn an_arm_pc_relative_load_reads_the_word_its_pool_displacement_names() {
    let image = "gotslot_arm_rules.so";
    let slots = symbol(image, "slots");
    assert_eq!(accesses(image, "direct"), [(slots, "read".to_owned())]);
    for function in ["overwritten", "joined"] {
        assert_eq!(accesses(image, function), [], "{function}");
    }
}
