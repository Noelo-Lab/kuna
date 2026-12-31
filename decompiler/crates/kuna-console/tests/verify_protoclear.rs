//! `Architecture::clear_function_prototype_pieces_at` takes back a prototype
//! parked on a `FunctionSymbol` — whether caller-parked, from DWARF, from the
//! library table, or marked as a stated entry: callers and the function itself
//! decompile as if none were parked, `stated_prototype` returns `None`, and a
//! prototype parked again applies again.

use std::path::PathBuf;

use kuna_base::address::Address;
use kuna_console::engine::{bootstrap_from_object, ConsoleProgram};
use kuna_console::project::{decompile_entry, DecompileOptions};
use kuna_decomp::database::PrototypeSource;
use kuna_decomp::dtype::type_metatype;
use kuna_decomp::fspec::PrototypePieces;

fn load_fixture(name: &str) -> ConsoleProgram {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap();
    let specs = root.join("specs").to_str().unwrap().to_string();
    let path = root.join("decompiler/crates/kuna-analysis/tests/fixtures").join(name);
    let mut prog = bootstrap_from_object(path.to_str().unwrap(), "", &[specs])
        .expect("bootstrap fixture with built processor specs");
    prog.commit_pending_analysis().expect("analysis commit succeeds");
    prog
}

fn decompile(prog: &mut ConsoleProgram, func: &str) -> String {
    let entry = prog.find_entry_by_name(func).expect("function in fixture");
    decompile_entry(prog, entry, &DecompileOptions::default())
        .code
        .expect("decompile succeeds")
}

/// Canonical entry address for a defined function (cross-ISA safe: uses
/// `FunctionEntry::addr` rather than a raw `.symtab` `lookup_symbol`, which
/// carries the mode LSB on ARM Thumb and on LSB-set MIPS16/microMIPS symbols).
fn entry_addr(prog: &ConsoleProgram, func: &str) -> Address {
    prog.find_entry_by_name(func).expect("function in fixture").addr
}

/// `status` declared as taking two `uint8` and returning `uint1`: a prototype
/// neither `entry` nor `status` itself can miss.
fn odd_status(prog: &ConsoleProgram) -> PrototypePieces {
    let types = prog.arch().types();
    let wide = types.get_base(8, type_metatype::TYPE_UINT).unwrap();
    PrototypePieces {
        name: "status".into(),
        outtype: Some(types.get_base(1, type_metatype::TYPE_UINT).unwrap()),
        intypes: vec![wide.clone(), wide],
        first_var_arg_slot: -1,
        ..Default::default()
    }
}

#[test]
fn a_cleared_callee_prototype_leaves_its_callers_as_they_were() {
    let mut prog = load_fixture("wordreturn_x86_64");
    prog.arch_mut().set_symbol_snapshot_cache(true);
    let status = entry_addr(&prog, "status");
    assert!(prog.arch().symboltab.function_proto_pieces_across_scopes(&status).is_none());
    assert!(prog.arch().symboltab.stated_prototype(&status).is_none());
    let caller_before = decompile(&mut prog, "entry");
    let callee_before = decompile(&mut prog, "status");

    let pieces = odd_status(&prog);
    prog.arch_mut().set_function_prototype_pieces_at(&status, pieces.clone());
    prog.arch_mut().symboltab.state_prototype_source(&status, PrototypeSource::Declared);
    assert_eq!(
        prog.arch().symboltab.stated_prototype(&status).map(|(_, source)| source),
        Some(PrototypeSource::Declared),
    );
    let caller_parked = decompile(&mut prog, "entry");
    let callee_parked = decompile(&mut prog, "status");
    assert_ne!(caller_parked, caller_before, "the parked prototype changed nothing:\n{caller_parked}");
    assert_ne!(callee_parked, callee_before, "the parked prototype did not affect callee:\n{callee_parked}");

    let gen_before_clear = prog.arch().symboltab.kuna_generation();
    prog.arch_mut().clear_function_prototype_pieces_at(&status);
    assert!(prog.arch().symboltab.kuna_generation() > gen_before_clear);
    assert!(prog.arch().symboltab.function_proto_pieces_across_scopes(&status).is_none());
    assert!(prog.arch().symboltab.stated_prototype(&status).is_none());
    // Naming a source while nothing is parked remains a no-op.
    prog.arch_mut().symboltab.state_prototype_source(&status, PrototypeSource::Declared);
    assert!(prog.arch().symboltab.stated_prototype(&status).is_none());
    assert_eq!(decompile(&mut prog, "entry"), caller_before);
    assert_eq!(decompile(&mut prog, "status"), callee_before);

    prog.arch_mut().set_function_prototype_pieces_at(&status, pieces);
    assert!(prog.arch().symboltab.stated_prototype(&status).is_none());
    assert_eq!(decompile(&mut prog, "entry"), caller_parked);
}

#[test]
fn clearing_removes_stated_dwarf_and_library_prototypes() {
    let mut dwarf = load_fixture("dwarf_enums_x86_64");
    let apply = entry_addr(&dwarf, "apply");
    assert_eq!(
        dwarf.arch().symboltab.stated_prototype(&apply).map(|(_, source)| source),
        Some(PrototypeSource::DebugInfo),
    );
    let with_dwarf = decompile(&mut dwarf, "apply");
    assert!(with_dwarf.contains("mode_append"), "expected DWARF enum in:\n{with_dwarf}");

    dwarf.arch_mut().clear_function_prototype_pieces_at(&apply);
    assert!(dwarf.arch().symboltab.function_proto_pieces_across_scopes(&apply).is_none());
    assert!(dwarf.arch().symboltab.stated_prototype(&apply).is_none());
    let after_clear = decompile(&mut dwarf, "apply");
    assert!(!after_clear.contains("mode_append"), "DWARF enum survived clear:\n{after_clear}");
    assert_ne!(after_clear, with_dwarf, "clearing DWARF prototype left apply unchanged");

    let mut lib = load_fixture("fauxware");
    let puts = lib.lookup_symbol("puts").expect("puts in fixture");
    assert_eq!(
        lib.arch().symboltab.stated_prototype(&puts).map(|(_, source)| source),
        Some(PrototypeSource::LibraryTable),
    );
    lib.arch_mut().clear_function_prototype_pieces_at(&puts);
    assert!(lib.arch().symboltab.function_proto_pieces_across_scopes(&puts).is_none());
    assert!(lib.arch().symboltab.stated_prototype(&puts).is_none());
}

#[test]
fn clearing_removes_stated_entry_mark_including_aliases() {
    let mut prog = load_fixture("fauxware");
    let main = entry_addr(&prog, "main");
    let alias = &main + 0x1000;
    prog.arch_mut()
        .symboltab
        .add_function_alias(&main, &alias)
        .expect("register alias on main");

    let mut pieces = odd_status(&prog);
    pieces.name = "main".into();
    for (park_at, clear_at) in [(&main, &alias), (&alias, &main)] {
        prog.arch_mut().set_stated_entry_prototype_at(park_at, pieces.clone());
        prog.arch_mut().symboltab.state_prototype_source(park_at, PrototypeSource::Declared);
        assert!(prog.arch().is_stated_entry(park_at));
        assert!(prog.arch().symboltab.function_proto_pieces_across_scopes(&main).is_some());
        assert!(prog.arch().symboltab.function_proto_pieces_across_scopes(&alias).is_some());

        prog.arch_mut().clear_function_prototype_pieces_at(clear_at);
        assert!(!prog.arch().is_stated_entry(&main));
        assert!(!prog.arch().is_stated_entry(&alias));
        assert!(prog.arch().symboltab.function_proto_pieces_across_scopes(&main).is_none());
        assert!(prog.arch().symboltab.function_proto_pieces_across_scopes(&alias).is_none());
        assert!(prog.arch().symboltab.stated_prototype(&main).is_none());
        assert!(prog.arch().symboltab.stated_prototype(&alias).is_none());
    }
}

#[test]
fn clearing_where_no_function_starts_changes_nothing() {
    let mut prog = load_fixture("wordreturn_x86_64");
    let before = decompile(&mut prog, "entry");
    let inside = &entry_addr(&prog, "entry") + 1;
    let gen_before = prog.arch().symboltab.kuna_generation();
    prog.arch_mut().clear_function_prototype_pieces_at(&inside);
    prog.arch_mut().clear_function_prototype_pieces_at(&Address::new_invalid());
    assert_eq!(prog.arch().symboltab.kuna_generation(), gen_before);
    assert_eq!(decompile(&mut prog, "entry"), before);
}
