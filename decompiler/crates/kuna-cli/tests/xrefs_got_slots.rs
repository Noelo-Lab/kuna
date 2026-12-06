//! A GOT slot reached through an address the code computes from its own
//! location is referenced by the load that reads it, on ARM32 and PPC32.

use crate::common;
use object::{Object, ObjectSymbol, ObjectSymbolTable};
use serde_json::Value;
use std::collections::BTreeMap;

/// The last is the `-fPIC` GCC build after `strip`, which leaves a library
/// only its dynamic symbols to size `twice`, whose second read follows a call.
const BUILDS: [&str; 7] = [
    "gotslot_arm_clang.so",
    "gotslot_thumb_clang.so",
    "gotslot_ppc_clang.so",
    "gotslot_ppc_gcc_bigpic.so",
    "gotslot_ppc_gcc_smallpic.so",
    "gotslot_ppc_gcc_bssplt.so",
    "gotslot_ppc_gcc_bigpic_stripped.so",
];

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
    file.symbols().chain(file.dynamic_symbols()).find(|s| s.name() == Ok(name)).unwrap_or_else(|| panic!("{name} in {image}")).address()
}

/// The functions that reference `to` and how, in address order.
fn readers(image: &str, to: u64) -> Vec<(String, String)> {
    rows(image, &["--to", &format!("{to:#x}"), "--kind", "read,write"])
        .iter()
        .map(|r| (r["from_function"]["name"].as_str().unwrap().to_owned(), r["kind"].as_str().unwrap().to_owned()))
        .collect()
}

/// The addresses `function` reads or writes apart from its own literal words:
/// ARM keeps them after the code, Clang's PPC32 word sits just ahead of it,
/// and GCC's PPC32 code has none.
fn accesses(image: &str, function: &str) -> Vec<(u64, String)> {
    let entry = symbol(image, function) & !1;
    let (lead, pool) = match image {
        _ if image.contains("_ppc_clang") => (4, 0),
        _ if image.contains("_ppc_") => (0, 0),
        _ => (0, 0x40),
    };
    rows(image, &["--from", function, "--kind", "read,write"])
        .iter()
        .map(|r| (r["to_address"].as_u64().unwrap(), r["kind"].as_str().unwrap().to_owned()))
        .filter(|&(to, _)| to + lead < entry || to >= entry + pool)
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

/// Each case of `gotslot_ppc_rules.s` reads or writes its own word of `slots`.
#[test]
fn a_ppc32_base_is_believed_only_where_every_path_derives_it() {
    let image = "gotslot_ppc_rules.so";
    let slots = symbol(image, "slots");
    let filed = |word: u64| -> Vec<String> {
        rows(image, &["--to", &format!("{:#x}", slots + 4 * word), "--kind", "read,write"]).iter().map(|r| r["kind"].as_str().unwrap().to_owned()).collect()
    };
    for (word, case) in [(0, "no idiom"), (1, "an idiom one path skips"), (3, "after the register is written"), (4, "a base in a register calls do not preserve"), (5, "the same after a call"), (13, "a called function past a call that does not return"), (15, "a cold part under its own symbol"), (16, "the tail the cold part jumps back into"), (17, "past the end of a function whose last call does not return"), (19, "past a trap in a function no symbol sizes"), (22, "past a conditional branch in a function no symbol sizes")] {
        assert_eq!(filed(word), [""; 0], "{case}");
    }
    for (word, case) in [(2, "before the register is written"), (7, "an early exit ahead of the prologue"), (8, "the first return path"), (9, "the second return path"), (10, "an idiom reached by a jump"), (11, "a load through the base"), (12, "a load that overwrites its base"), (14, "before a call that does not return"), (18, "before the call that ends a function"), (20, "before the trap"), (21, "through a copy made with mr"), (23, "before the conditional branch")] {
        assert_eq!(filed(word), ["read"], "{case}");
    }
    assert_eq!(filed(6), ["write"]);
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
