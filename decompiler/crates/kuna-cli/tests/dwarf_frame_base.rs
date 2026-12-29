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

/// Without an unwind record nothing says where RBP is, so nothing is named. Here the
/// table's first length is its terminator.
#[test]
fn a_base_without_a_known_place_names_nothing() {
    let without = |function| code_with("clang_O0_x86_64", function, ".eh_frame", |table, _| table[..4].fill(0));
    let pick = without("pick");
    assert!(pick.contains("// stack - 0x28") && pick.contains("// stack - 0x2c"), "{pick}");
    assert!(!pick.contains("third") && !pick.contains("fourth"), "{pick}");
    let late = without("late");
    assert!(late.contains("// stack - 0x38") && !late.contains("kept"), "{late}");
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

/// The C of `function` in a copy of `dwarfframebase_<build>.so` whose `section` `edit`
/// changes. `edit` gets the address of `function` too.
fn code_with(build: &str, function: &str, section: &str, edit: impl FnOnce(&mut [u8], u64)) -> String {
    use object::{Object, ObjectSection, ObjectSymbol};
    let mut image = std::fs::read(common::fixture(&format!("dwarfframebase_{build}.so"))).unwrap();
    let file = object::File::parse(&*image).unwrap();
    let address = file.symbols().find(|symbol| symbol.name() == Ok(function)).unwrap().address();
    let (start, size) = file.section_by_name(section).unwrap().file_range().unwrap();
    edit(&mut image[start as usize..][..size as usize], address);
    let changed = common::scratch_file("dwarf-frame-base", "so");
    std::fs::write(&changed, &image).unwrap();
    let (out, err, status) = common::run_kuna(&["decompile", changed.to_str().unwrap(), function]);
    std::fs::remove_file(&changed).unwrap();
    assert_eq!(status, 0, "{build} {function}: {err}");
    out
}

/// `late`'s list has five entries and is the first of its section. It places `kept`
/// where it starts at the entry, given as an offset from the unit's start or, as GCC
/// does in strict DWARF 2, as an address, and where every entry gives the same place.
#[test]
fn a_list_places_the_locals_only_where_all_of_it_agrees() {
    // Start, end, the expression's length, and `DW_OP_breg7` with its offset.
    const ENTRY: usize = 8 + 8 + 2 + 2;
    type Edit = fn(&mut [u8], u64);
    let edits: [(&str, Edit, bool); 5] = [
        ("as built", |_, _| {}, true),
        (
            "addresses",
            |list, late| {
                let start = late - u64::from_le_bytes(list[..8].try_into().unwrap());
                for field in list[..5 * ENTRY].chunks_mut(ENTRY).flat_map(|entry| entry[..16].chunks_mut(8)) {
                    let address = start + u64::from_le_bytes((&*field).try_into().unwrap());
                    field.copy_from_slice(&address.to_le_bytes());
                }
            },
            true,
        ),
        ("a late start", |list, _| list[0] += 1, false),
        ("no code at the entry", |list, _| list.copy_within(..8, 8), false),
        ("another place at the end", |list, _| list[5 * ENTRY - 1] += 8, false),
    ];
    for (name, edit, named) in edits {
        let out = code_with("gcc_O2_dwarf2_x86_64", "late", ".debug_loc", edit);
        assert_eq!(out.contains("kept"), named, "{name}:\n{out}");
    }
}

/// GCC states the call frame address: this held before.
#[test]
fn the_call_frame_address_keeps_its_place() {
    let wanted = ["int third [4]; // stack - 0x18", "int fourth; // stack - 0x1c", "fill(third,4);", "fill(&fourth,1);"];
    check("gcc_O2_x86_64", "pick", &wanted, &[]);
}
