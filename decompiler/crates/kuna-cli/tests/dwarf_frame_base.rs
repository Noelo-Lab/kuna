//! A stack variable DWARF locates from the frame base has its name and type at
//! its own place, whichever base the function states (kuna `dwarfframebase`).
//!
//! Every base used to be read as the call frame address, which only GCC's is: on
//! x86-64 a variable clang locates from RBP was 16 bytes too high.

use crate::common;

/// The C of `function` in `dwarfframebase_<build>.so`.
fn code(build: &str, function: &str) -> String {
    let image = common::fixture(&format!("dwarfframebase_{build}.so"));
    let (out, err, status) = common::run_kuna(&["decompile", &image, function]);
    assert_eq!(status, 0, "{build} {function}: {err}");
    out
}

/// The C of `function` has each text of `wanted`, and no text of `absent`.
#[track_caller]
fn check(build: &str, function: &str, wanted: &[&str], absent: &[&str]) {
    let out = code(build, function);
    for text in wanted {
        assert!(out.contains(text), "{build} {function} has no `{text}`:\n{out}");
    }
    for text in absent {
        assert!(!out.contains(text), "{build} {function} has `{text}`:\n{out}");
    }
}

/// The stack variables of `function` in the JSON, each with its offset, by name.
fn stack_variables(build: &str, function: &str) -> Vec<(String, i64)> {
    let image = common::fixture(&format!("dwarfframebase_{build}.so"));
    let (out, err, status) = common::run_kuna(&["decompile", &image, function, "--json"]);
    assert_eq!(status, 0, "{build} {function}: {err}");
    let document: serde_json::Value = serde_json::from_str(&out).expect("json");
    let rows = document["functions"][0]["variables"].as_array().expect("variables").iter();
    let mut found: Vec<_> = rows
        .filter(|row| row["kind"] == "stack")
        .map(|row| (row["name"].as_str().unwrap().to_string(), row["stack_offset"].as_i64().unwrap()))
        .collect();
    found.sort();
    found
}

#[test]
fn a_frame_pointer_places_the_locals() {
    let pick = ["fill(third,4);", "fill(&fourth,1);", "return third[second & 3] + fourth;"];
    check("clang_O0_x86_64", "pick", &["int third [4]; // stack - 0x28", "int fourth; // stack - 0x2c"], &[]);
    check("clang_O0_x86_64", "pick", &pick, &[]);
    check("clang_O0_i386", "pick", &["int third [4]; // stack - 0x18", "int fourth; // stack - 0x1c"], &[]);
    check("clang_O0_i386", "pick", &pick, &[]);
}

/// On AArch64 and ARM these two spill slots are all clang locates from the frame
/// pointer. ARM's unwind table is `.debug_frame`.
#[test]
fn a_frame_pointer_places_the_parameters() {
    let aarch64 = ["int first_1; // stack - 0x14", "long second_1; // stack - 0x20", "second_1 = second;"];
    check("clang_O0_aarch64", "pick", &aarch64, &[]);
    let arm = ["int first_1; // stack - 0xc", "int second_1; // stack - 0x10", "second_1 = second;"];
    check("clang_O0_arm", "pick", &arm, &[]);
}

#[test]
fn a_stack_pointer_places_the_locals() {
    let wanted = ["int third [4]; // stack - 0x18", "int fourth; // stack - 0x1c", "fill(third,4);", "fill(&fourth,1);"];
    check("clang_O2_x86_64", "pick", &wanted, &[]);
}

/// AArch64's `leaf` locates all four from the stack pointer, after it has moved.
#[test]
fn a_stack_pointer_places_the_variables_of_a_leaf() {
    let wanted = [("first", -4), ("fourth", -32), ("second", -16), ("third", -20)];
    assert_eq!(stack_variables("clang_O0_aarch64", "leaf"), wanted.map(|(name, at)| (name.to_string(), at)));
}

/// `spread` pushes two arguments, so clang states the call frame address plus -32.
#[test]
fn a_constant_after_the_call_frame_address_places_the_locals() {
    let wanted = ["int only [2]; // stack - 0x8", "int other; // stack - 0xc", "fill(only,2);", "fill(&other,1);"];
    check("clang_O2_x86_64", "spread", &wanted, &[]);
}

/// The definition of `Counter::add` takes its name from its declaration.
#[test]
fn a_method_defined_out_of_its_class_has_its_locals() {
    let wanted = ["int parts [4]; // stack - 0x28", "int total; // stack - 0x2c", "fill(parts,4);", "fill(&total,1);"];
    check("method_x86_64", "Counter::add", &wanted, &[]);
}

/// Without an unwind table nothing says where RBP is, so nothing is named.
#[test]
fn a_base_without_a_known_place_names_nothing() {
    check("nounwind_x86_64", "pick", &["// stack - 0x28", "// stack - 0x2c"], &["third", "fourth"]);
    check("nounwind_x86_64", "late", &["// stack - 0x38"], &["kept"]);
}

/// In DWARF 2 GCC states a location list, and RSP plus 8 in a function without a
/// frame. Neither has a mark where the prologue ends.
#[test]
fn a_dwarf_2_image_of_gcc_keeps_its_places() {
    let pick = ["int third [4]; // stack - 0x18", "int fourth; // stack - 0x1c", "fill(third,4);", "fill(&fourth,1);"];
    check("gcc_O2_dwarf2_x86_64", "pick", &pick, &[]);
    let leaf = [("fourth", -8), ("third", -12)];
    assert_eq!(stack_variables("gcc_O2_dwarf2_x86_64", "leaf"), leaf.map(|(name, at)| (name.to_string(), at)));
}

/// A list starts at the function's entry, given as an offset from the unit's start or,
/// as GCC does in strict DWARF 2, as an address. Anywhere else the stack pointer may
/// have moved, so a list that starts there names nothing.
#[test]
fn a_list_places_the_locals_only_from_the_entry() {
    use object::{Object, ObjectSection, ObjectSymbol};
    let mut image = std::fs::read(common::fixture("dwarfframebase_gcc_O2_dwarf2_x86_64.so")).unwrap();
    let file = object::File::parse(&*image).unwrap();
    let late = file.symbols().find(|symbol| symbol.name() == Ok("late")).unwrap().address();
    // `late`'s list is the first of the section, and its start is the first field.
    let start = file.section_by_name(".debug_loc").unwrap().file_range().unwrap().0 as usize;
    for (address, named) in [(late, true), (late + 1, false)] {
        image[start..start + 8].copy_from_slice(&address.to_le_bytes());
        let changed = common::scratch_file("dwarf-frame-base", "so");
        std::fs::write(&changed, &image).unwrap();
        let (out, err, status) = common::run_kuna(&["decompile", changed.to_str().unwrap(), "late"]);
        std::fs::remove_file(&changed).unwrap();
        assert_eq!(status, 0, "{err}");
        assert_eq!(out.contains("kept"), named, "a list from {address:#x}:\n{out}");
    }
}

/// GCC states the call frame address: this held before.
#[test]
fn the_call_frame_address_keeps_its_place() {
    let wanted = ["int third [4]; // stack - 0x18", "int fourth; // stack - 0x1c", "fill(third,4);", "fill(&fourth,1);"];
    for build in ["gcc_O0_x86_64", "gcc_O2_x86_64"] {
        check(build, "pick", &wanted, &[]);
    }
}
