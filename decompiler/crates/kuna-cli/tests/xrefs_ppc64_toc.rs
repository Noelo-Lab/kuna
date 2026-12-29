//! What a PowerPC64 function reaches through its TOC pointer is referenced by
//! the instruction that reaches it, under both ABIs and both linkers' layouts.

use crate::common;
use object::{Object, ObjectSection, ObjectSymbol, ObjectSymbolTable};
use serde_json::Value;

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

fn symbol(image: &str, name: &str) -> u64 {
    let bytes = std::fs::read(common::fixture(image)).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    file.symbols().find(|s| s.name() == Ok(name)).unwrap_or_else(|| panic!("{name} in {image}")).address()
}

/// What `function` reads, writes or takes the address of, in address order of
/// the instructions.
fn accesses(image: &str, function: &str) -> Vec<(u64, String)> {
    rows(image, &["--from", function, "--kind", "read,write,data"])
        .iter()
        .map(|r| (r["to_address"].as_u64().unwrap(), r["kind"].as_str().unwrap().to_owned()))
        .collect()
}

fn one(to: u64, kind: &str) -> Vec<(u64, String)> {
    vec![(to, kind.to_owned())]
}

/// The slot each dynamic relocation fills, by the symbol it names.
fn slot(image: &str, name: &str) -> u64 {
    let bytes = std::fs::read(common::fixture(image)).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let symbols = file.dynamic_symbol_table().unwrap();
    file.dynamic_relocations()
        .unwrap()
        .find_map(|(at, reloc)| match reloc.target() {
            object::RelocationTarget::Symbol(index) => (symbols.symbol_by_index(index).unwrap().name() == Ok(name)).then_some(at),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{name} in {image}"))
}

/// The last is a position-dependent executable, whose global entries the
/// linker rewrote to `lis r2,hi; addi r2,r2,lo`.
#[test]
fn an_imports_toc_word_is_read_by_every_load_of_it_and_found_by_name() {
    for image in
        ["gotslot_ppc64_gcc.so", "gotslot_ppc64le_gcc.so", "gotslot_ppc64le_clang.so", "gotslot_ppc64le_gcc_nopie"]
    {
        let readers: Vec<(String, String)> = rows(image, &["--to", "shared_count"])
            .iter()
            .map(|r| (r["from_function"]["name"].as_str().unwrap().to_owned(), r["kind"].as_str().unwrap().to_owned()))
            .collect();
        let read = |f: &str| (f.to_owned(), "read".to_owned());
        assert_eq!(readers, [read("read_shared"), read("write_shared"), read("twice")], "{image}");
        assert_eq!(accesses(image, "read_shared"), one(slot(image, "shared_count"), "read"), "{image}");
    }
    for image in ["gotslot_ppc64_gcc.so", "gotslot_ppc64le_gcc.so", "gotslot_ppc64le_clang.so"] {
        assert_eq!(accesses(image, "through_handler"), one(slot(image, "handler"), "read"), "{image}");
    }
}

#[test]
fn a_high_half_reaches_the_access_that_completes_it() {
    for image in ["toc_access_ppc64_gcc.so", "toc_access_ppc64le_gcc.so"] {
        let far = symbol(image, "far_bytes") + 0x1fff0;
        let near = symbol(image, "near_count");
        assert_eq!(accesses(image, "read_far"), one(far, "read"), "{image}");
        assert_eq!(accesses(image, "write_far"), one(far, "write"), "{image}");
        assert_eq!(accesses(image, "far_address"), one(far, "data"), "{image}");
        assert_eq!(accesses(image, "read_near"), one(near, "read"), "{image}");
        // After a call through a pointer, which under ELFv1 runs with the
        // callee's TOC pointer in r2 until the reload.
        assert_eq!(accesses(image, "through"), one(near, "read"), "{image}");
    }
}

/// Clang takes the address of `far_bytes` and indexes it, and LLD maps
/// `.rodata` in the image's first page, below the floor an immediate must
/// clear to be read as an address.
#[test]
fn clang_and_lld_forms_are_read_too() {
    let image = "toc_access_ppc64le_clang.so";
    let far = symbol(image, "far_bytes");
    let near = symbol(image, "near_count");
    let primes = symbol(image, "primes");
    assert!(primes < 0x1000, "{primes:#x}");
    assert_eq!(accesses(image, "prime"), one(primes, "data"));
    for function in ["read_far", "write_far", "far_address"] {
        assert_eq!(accesses(image, function), one(far, "data"), "{function}");
    }
    assert_eq!(accesses(image, "read_near"), one(near, "read"));
    assert_eq!(accesses(image, "through"), one(near, "read"));
}

/// The TOC base is 0x10000 past the function, so its entry pair ends in
/// `addi r2,r2,0`.
#[test]
fn an_entry_pair_with_a_zero_low_half_is_one() {
    let image = "toc_entry_ppc64le.so";
    assert_eq!(accesses(image, "round"), one(symbol(image, "word"), "read"));
}

#[test]
fn the_toc_pointer_is_believed_only_where_it_holds() {
    let image = "toc_rules_ppc64le.so";
    let slots = symbol(image, "slots");
    let far = symbol(image, "far");
    let toc = {
        let bytes = std::fs::read(common::fixture(image)).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        file.section_by_name(".got").unwrap().address() + 0x8000
    };
    assert_eq!(accesses(image, "plain"), one(slots, "read"));
    assert_eq!(accesses(image, "reloaded"), one(slots + 40, "read"));
    assert_eq!(accesses(image, "self_copy"), one(slots + 80, "read"));
    assert_eq!(accesses(image, "barrier"), one(slots + 128, "read"));
    assert_eq!(accesses(image, "kept"), [(far, "read".to_owned()), (far + 4, "read".to_owned())]);
    assert_eq!(accesses(image, "past_branch"), one(far + 40, "read"));
    assert_eq!(accesses(image, "past_return"), [(far + 8, "read".to_owned()), (far + 12, "write".to_owned())]);
    assert_eq!(accesses(image, "zero_high"), one(slots + 88, "read"));
    assert_eq!(accesses(image, "copied"), one(slots + 96, "read"));
    assert_eq!(accesses(image, "zero_low"), one(toc + 0x20000, "data"));
    assert_eq!(accesses(image, "far_add"), one(toc + 0x20000, "data"));
    assert_eq!(accesses(image, "two_high"), one(toc + 0x20008, "read"));
    assert_eq!(accesses(image, "updated"), one(far + 48, "read"));
    for refused in [
        "wrong_entry",
        "scratch",
        "left_foreign",
        "unreloaded",
        "wrong_slot",
        "entered_foreign",
        "clobbered",
        "joined",
        "looped",
        "across_call",
        "copied_half",
        "trapped",
        "hot",
        "cold_half",
        "cold_next",
        "jumps_foreign",
        "hot_li",
        "cold_li",
        "saved_foreign",
        "hot_saved",
        "cold_saved",
        "falls_out",
        "fallen",
        "after_foreign",
    ] {
        assert_eq!(accesses(image, refused), [], "{refused}");
    }
    // The load after `trapped` has no symbol: nothing refers to its word.
    assert_eq!(rows(image, &["--to", &format!("{:#x}", far + 52)]).len(), 0);
}

/// A use of r2 the rule does not model refuses the function, and the ones it
/// jumps into, and nothing else.
#[test]
fn a_function_that_misuses_the_toc_pointer_files_nothing() {
    let image = "toc_scratch_ppc64le.so";
    let slots = symbol(image, "slots");
    assert_eq!(accesses(image, "away_and_back"), one(slots, "read"));
    assert_eq!(accesses(image, "after_padding"), one(slots + 80, "read"));
    // A call through a register with no reload stops the run's rows, no more.
    assert_eq!(accesses(image, "called_unreloaded"), one(slots + 88, "read"));
    assert_eq!(accesses(image, "runs_into_entry"), one(slots + 96, "read"));
    assert_eq!(rows(image, &["--to", &format!("{:#x}", slots + 104)]).len(), 1);
    assert_eq!(accesses(image, "tail_through"), one(slots + 112, "read"));
    for refused in [
        "stores_then_jumps",
        "lands_reloading",
        "mid_pair",
        "jumps_mid_pair",
        "loops_mid_pair",
        "slot_other",
        "slot_part",
        "moved_stack",
        "conditional_jump",
        "through_frame_copy",
        "indexed_store",
        "moved_frame",
        "hot_stop",
        "cold_stop",
    ] {
        assert_eq!(accesses(image, refused), [], "{refused}");
    }
}

/// `isel` is decoded only under a language that has it.
#[test]
fn a_conditional_select_of_the_toc_pointer_is_no_copy() {
    let image = "toc_isel_ppc64le.so";
    let slots = symbol(image, "slots");
    let read: Vec<(u64, String)> = rows(image, &["--from", "selected", "--kind", "read,write,data", "--target", "PowerPC:LE:64:A2ALT"])
        .iter()
        .map(|r| (r["to_address"].as_u64().unwrap(), r["kind"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(read, one(slots + 8, "read"));
}

/// Pc-relative code keeps any value in r2, here set by a prefixed load the walk
/// does not decode. A function whose own entry pair forms the TOC base is still
/// read.
#[test]
fn pc_relative_code_has_no_toc_pointer() {
    let image = "toc_pcrel_ppc64le.so";
    assert_eq!(accesses(image, "hot.cold"), []);
    assert_eq!(accesses(image, "read_near"), one(symbol(image, "near_count"), "read"));
}

/// Without one pc-relative instruction, code for that mode still allocates r2,
/// and only the TOC code of the image reads through a TOC pointer. Nothing in
/// the stripped copy says where `fatal`, which does not return, ends.
#[test]
fn a_foreign_cold_part_reads_through_no_toc_pointer() {
    let image = "toc_cold_ppc64le.so";
    let stripped = "toc_cold_stripped_ppc64le.so";
    let failures = symbol(image, "failures");
    let checks = symbol(image, "checks");
    let both = |a: u64, a_kind: &str, b: u64, b_kind: &str| vec![(a, a_kind.to_owned()), (b, b_kind.to_owned())];
    for file in [image, stripped] {
        assert_eq!(accesses(file, "checked"), both(checks, "read", checks, "write"), "{file}");
        for cold in ["hot_field", "hot_word", "hot_field.cold", "hot_word.cold"] {
            let at = format!("{:#x}", symbol(image, cold));
            assert_eq!(accesses(file, &at), [], "{file} {cold}");
        }
        for (word, users) in [(failures, 3), (checks, 3)] {
            assert_eq!(rows(file, &["--to", &format!("{word:#x}")]).len(), users, "{file} {word:#x}");
        }
        let mut fatal = accesses(file, "fatal");
        fatal.sort();
        assert_eq!(fatal, both(failures, "read", failures, "write"), "{file}");
    }
    // The TOC code's own cold part is reached by a jump from its hot part.
    assert_eq!(accesses(image, "checked.cold"), both(failures, "write", checks, "read"));
}

/// A function that ends in a trap, or in a call through a pointer that does not
/// return, has another function's cold part right behind it. Nothing in this
/// stripped file says where it ends.
#[test]
fn a_function_that_ends_without_a_branch_does_not_go_on_into_a_foreign_cold_part() {
    let image = "toc_runs_on_ppc64le.so";
    let bytes = std::fs::read(common::fixture(image)).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let trapped = file.section_by_name(".bss").unwrap().address();
    let called = trapped + 8;
    assert_eq!(accesses(image, "ends_in_trap"), one(trapped, "write"));
    assert_eq!(accesses(image, "ends_in_call"), [(called, "write".to_owned()), (called, "read".to_owned())]);
}

/// The entry pairs of `caller` and `other_save` state another module's base.
/// `caller` calls `other_save` behind its pair, where it saves that r2 and reads
/// through it, and nothing in this stripped file says where `other_save` starts.
#[test]
fn a_save_of_the_toc_pointer_does_not_say_whose_it_is() {
    let image = "toc_other_base_ppc64le.so";
    let calls = rows(image, &["--from", "caller", "--kind", "call"]);
    let other_save = calls[0]["to_address"].as_u64().unwrap();
    assert_eq!(accesses(image, &format!("{other_save:#x}")), []);
    assert_eq!(accesses(image, "caller"), []);
    let bytes = std::fs::read(common::fixture(image)).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let word = file.section_by_name(".data").unwrap().address();
    assert_eq!(accesses(image, "own"), one(word, "read"));
}

/// `arm` takes the address of `expire` through the TOC pointer, and `expire`
/// calls `arm`. `kuna xrefs` lists it, and the order of a whole-program
/// decompilation, which numbers the records by it, does not follow it.
#[test]
fn an_address_taken_through_the_toc_pointer_does_not_order_the_decompilation() {
    let image = "toc_order_ppc64le.so";
    let arm = format!("{:#x}", symbol(image, "arm"));
    assert_eq!(accesses(image, &arm), one(symbol(image, "expire"), "data"));
    let path = common::fixture(image);
    let (text, stderr, status) = common::run_kuna(&["decompile-all", path.as_str()]);
    assert_eq!(status, 0, "{stderr}\n{text}");
    assert!(text.contains("void arm(struct_0 *a0,unsigned short a1)"), "{text}");
    assert!(text.contains("void expire(struct_1 *a0)"), "{text}");
    let (graph, stderr, status) = common::run_kuna(&["decompile-graph", path.as_str()]);
    assert_eq!(status, 0, "{stderr}");
    let graph: Value = serde_json::from_str(&graph).unwrap();
    assert!(graph["edges"].as_array().unwrap().iter().all(|edge| edge["kind"] == "call"), "{}", graph["edges"]);
}
