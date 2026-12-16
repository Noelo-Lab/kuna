//! What states each name the engine registers, and the loader's stub, slot and
//! binding facts, on real images: `ConsoleProgram::function_symbol_records`,
//! `data_symbol_records` and `import_slot_records`, and `FunctionEntry`'s
//! `origin` and `import`.

use std::path::PathBuf;

use kuna_console::engine::{bootstrap_from_object, ConsoleProgram, FunctionEntry, NameSource};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn load(name: &str) -> ConsoleProgram {
    let root = repo_root();
    let spec_roots = vec![root.join("specs").to_str().unwrap().to_string()];
    let path = root.join("decompiler/crates/kuna-analysis/tests/fixtures").join(name);
    let mut prog = bootstrap_from_object(path.to_str().unwrap(), "", &spec_roots)
        .unwrap_or_else(|e| panic!("bootstrap {name}: {}", e.explain()));
    prog.commit_pending_analysis().expect("analysis commit succeeds");
    prog
}

fn entry(prog: &ConsoleProgram, vma: u64) -> FunctionEntry {
    prog.function_entries_canonical()
        .into_iter()
        .find(|e| e.addr.get_offset() == vma)
        .unwrap_or_else(|| panic!("no entry at {vma:#x}"))
}

/// A C++ method's `.symtab` name is registered demangled; its record keeps the
/// mangled spelling, whose full form has the parameter list, and the binding.
#[test]
fn a_symbol_table_name_keeps_its_spelling_and_binding() {
    let prog = load("cpp_mangled_x86_64");
    let records = prog.function_symbol_records();
    let baz = records.iter().find(|r| r.addr == 0x401136).expect("foo::Bar::baz");
    assert_eq!(baz.name, "foo::Bar::baz");
    assert_eq!(baz.origin.as_ref().map(|o| o.source), Some(NameSource::SymbolTable));
    assert_eq!(baz.raw_name(), Some("_ZN3foo3Bar3bazEi"));
    assert_eq!(baz.full_name().as_deref(), Some("foo::Bar::baz(int)"));
    assert_eq!(baz.binding.as_deref(), Some("global"));
    let dummy = records.iter().find(|r| r.name == "frame_dummy").expect("frame_dummy");
    assert_eq!(dummy.binding.as_deref(), Some("local"));
    assert_eq!(dummy.raw_name(), Some("frame_dummy"));

    let baz = entry(&prog, 0x401136);
    assert_eq!(baz.origin.as_ref().map(|o| o.source), Some(NameSource::SymbolTable));
    assert_eq!(baz.raw_name(), Some("_ZN3foo3Bar3bazEi"));
    assert_eq!(baz.import, None);
}

/// An ELF PLT stub states the import its slot's relocation binds, and the
/// slot is listed with that import and its binding.
#[test]
fn an_elf_plt_stub_states_its_import() {
    let prog = load("plt_import_x86_64");
    let stub = entry(&prog, 0x10013e0);
    assert_eq!(stub.import.as_deref(), Some("strfry"));
    assert_eq!(entry(&prog, 0x1001380).import, None, "main is no stub");
    let slot = prog.import_slot_records().iter().find(|s| s.addr == 0x10024f8).expect("strfry's slot");
    assert_eq!(slot.size, 8);
    let (name, origin) = slot.import.as_ref().expect("the slot names its import");
    assert_eq!(name, "strfry");
    assert_eq!(origin.source, NameSource::SymbolTable);
    assert_eq!(slot.binding, Some("global"));
}

/// A `GLOB_DAT` slot of a weak undefined symbol says so; a data symbol keeps
/// the size and binding its table states.
#[test]
fn an_import_slot_and_a_data_symbol_carry_their_binding() {
    let prog = load("elf_slotvalues_x86_64.so");
    let slots = prog.import_slot_records();
    let named = |addr: u64| {
        let slot = slots.iter().find(|s| s.addr == addr).unwrap_or_else(|| panic!("slot {addr:#x}"));
        (slot.import.as_ref().map(|(name, _)| name.as_str()), slot.binding)
    };
    assert_eq!(named(0x2530), (Some("read"), Some("global")));
    assert_eq!(named(0x2540), (Some("imported_counter"), Some("global")));
    assert_eq!(named(0x2548), (Some("hook"), Some("weak")));
    let data = prog.data_symbol_records();
    let hook = data.iter().find(|d| d.name == "g_hook").expect("g_hook");
    assert_eq!((hook.addr, hook.size), (0x3568, Some(8)));
    assert_eq!(hook.origin.source, NameSource::SymbolTable);
    assert_eq!(hook.binding.as_deref(), Some("local"));
}

/// A PE import by ordinal is named by the ordinal table where it lists the
/// export, and composed from the DLL's name where it does not.
#[test]
fn a_pe_ordinal_import_states_which_table_names_it() {
    let prog = load("pe_ordinal_i386.exe");
    let slots = prog.import_slot_records();
    let named = |addr: u64| {
        let slot = slots.iter().find(|s| s.addr == addr).unwrap_or_else(|| panic!("slot {addr:#x}"));
        let (name, origin) = slot.import.as_ref().expect("named slot");
        (name.as_str(), origin.source, slot.binding)
    };
    assert_eq!(named(0x401000), ("SysAllocString", NameSource::OrdinalTable, None));
    assert_eq!(named(0x401010), ("socket", NameSource::OrdinalTable, None));
    assert_eq!(named(0x401020), ("MYLIB_Ordinal_7", NameSource::Composed, None));
}

/// A Mach-O stub states its import as the symbol table spells it, with the
/// leading `_`; the defined `main` keeps that spelling too.
#[test]
fn a_macho_stub_states_its_import_as_the_table_spells_it() {
    let prog = load("macho_imports");
    assert_eq!(entry(&prog, 0x1000005cc).import.as_deref(), Some("_printf"));
    let main = prog.function_symbol_records().into_iter().find(|r| r.addr == 0x1000005b0 && r.name == "main");
    let main = main.expect("main's record");
    assert_eq!(main.raw_name(), Some("_main"));
    assert_eq!(main.origin.as_ref().map(|o| o.source), Some(NameSource::SymbolTable));
    let slot = prog.import_slot_records().iter().find(|s| s.addr == 0x100003000).cloned().expect("printf's slot");
    let (name, origin) = slot.import.expect("named slot");
    assert_eq!((name.as_str(), origin.raw_name(&name)), ("printf", "_printf"));
    assert_eq!(slot.binding, Some("global"));
}

/// An entry nothing names is a placeholder, whatever its spelling.
#[test]
fn an_unnamed_entry_is_a_placeholder() {
    let prog = load("pe_imports_stripped.exe");
    let entries = prog.function_entries_canonical();
    let placeholders: Vec<_> = entries.iter().filter(|e| e.name.starts_with("sub_") || e.name.starts_with("FUN_")).collect();
    assert!(!placeholders.is_empty());
    for e in placeholders {
        assert_eq!(e.origin.as_ref().map(|o| o.source), Some(NameSource::Placeholder), "{}", e.name);
    }
}

/// A PE whose `AddressOfEntryPoint` is 0 states no entry point.
#[test]
fn a_resource_only_dll_has_no_entry_point() {
    for name in ["resonly_dll_x86_64.dll", "resonly_dll_i386.dll"] {
        let prog = load(name);
        assert_eq!(prog.image_metadata().and_then(|m| m.entry), None, "{name}");
    }
}
