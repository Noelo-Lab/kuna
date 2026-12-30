//! e2e proof that a type another DWARF unit holds is read (kuna `dwarfcrossunit`).
//!
//! Link-time optimization names such a type by its `.debug_info` offset and
//! `-fdebug-types-section` by a signature. Read as an absent type, the reference
//! said `void`: the declared `int` of `room` became `void`, and its body, which
//! only computes the result, was deleted.

use std::path::PathBuf;

use kuna_console::engine::bootstrap_from_object;
use kuna_console::ifacedecomp::{execute, register_decomp_commands, IfaceDecompData, DECOMPILE_MODULE};
use kuna_console::ifaceterm::ConsoleCommands;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// The C of `func` in the fixture `bin`, with the DWARF facts committed.
fn decompile(bin: &str, func: &str) -> String {
    let root = repo_root();
    let spec_roots = vec![root.join("specs").to_str().unwrap().to_string()];
    let path = root.join("decompiler/crates/kuna-analysis/tests/fixtures").join(bin);
    let mut prog = bootstrap_from_object(path.to_str().unwrap(), "", &spec_roots)
        .expect("bootstrap fixture with built processor specs");
    prog.commit_pending_analysis().expect("analysis commit succeeds");

    let cmds = vec![format!("load function {func}"), "decompile".into(), "print C".into()];
    let count = cmds.len();
    let mut status = ConsoleCommands::into_status(cmds);
    register_decomp_commands(&mut status);
    {
        let data = status.get_data_mut(DECOMPILE_MODULE).unwrap();
        let dcp = data.as_any_mut().downcast_mut::<IfaceDecompData>().unwrap();
        dcp.conf = Some(prog);
    }
    for _ in 0..count {
        execute(&mut status);
    }
    status.optr.clone()
}

/// Every string of `wanted` is in the C of `func`.
#[track_caller]
fn prints(bin: &str, func: &str, wanted: &[&str]) {
    let code = decompile(bin, func);
    for text in wanted {
        assert!(code.contains(text), "expected `{text}` in {bin} {func}; got:\n{code}");
    }
}

/// `room`'s `int` is in the first unit, as are the types of the members it
/// reads: it returns their difference. `last` returns a type of its own unit.
#[test]
fn a_return_type_in_another_unit_is_not_void() {
    let bin = "dwarfcrossunit_x86_64.so";
    prints(bin, "room", &["int4 room(list *list)", "return list->room - list->used;"]);
    prints(bin, "last", &["item * last(list *list)", "list->items", "list->used"]);
}

/// The first unit, which holds the types, reads as before, and a function that
/// declares no result stays `void`.
#[test]
fn an_absent_return_type_is_still_void() {
    let bin = "dwarfcrossunit_x86_64.so";
    prints(bin, "count", &["int4 count(list *list)", "return list->used;"]);
    prints(bin, "forget", &["void forget(list *list)", "list->used = 0;"]);
}

/// The structs of a namespace, one of them nested in another, keep their
/// qualified names and members, and an 8-byte one is returned in a register, not
/// through a hidden pointer. The types are in the other file's unit, in DWARF 4
/// type units and in DWARF 5 ones.
#[test]
fn a_struct_in_another_unit_keeps_its_name_and_members() {
    for bin in [
        "dwarfcrossunit_shop_lto_x86_64.so",
        "dwarfcrossunit_shop_types4_x86_64.so",
        "dwarfcrossunit_shop_types5_x86_64.so",
    ] {
        prints(bin, "code_of", &["int8 code_of(shop::item *item)", "return (item->label).code;"]);
        prints(bin, "code_at", &["int8 code_at(shop::item::tag *tag)", "return tag->code;"]);
        prints(bin, "whole_of", &["int4 whole_of(shop::item *item)", "return (item->cost).whole;"]);
        prints(bin, "price_of", &["shop::price price_of(shop::item *item)", "item->cost"]);
    }
}

/// GCC defines a type unit's struct outside the scope that names it. Three structs
/// named `node`, two of them 8 bytes long, stay three: read without their scopes,
/// one had the members of another.
#[test]
fn a_struct_gcc_defines_outside_its_scope_keeps_its_qualified_name() {
    let bin = "dwarfcrossunit_scope_gcc_x86_64.so";
    prints(bin, "right_of", &["int4 right_of(tree::node *node)", "return node->right;"]);
    prints(bin, "next_of", &["int4 next_of(list::node *node)", "return node->next;"]);
    prints(bin, "to_of", &["int4 to_of(graph::node *node)", "return node->to;"]);
}
