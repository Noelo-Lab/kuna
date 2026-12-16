//! What states each name the engine registers, and the loader's stub, slot,
//! binding and segment access facts, on real images:
//! `ConsoleProgram::function_symbol_records`, `data_symbol_records`,
//! `import_slot_records` and `segment_records`, and `FunctionEntry`'s `origin`
//! and `import`.

use std::path::PathBuf;

use kuna_console::engine::{bootstrap_from_object, ConsoleProgram, FunctionEntry, NameOrigin, NameSource};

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

/// A Mach-O stub states its import as its slot's record names it, without
/// the leading `_` the record's origin keeps. A defined function is
/// registered as the table spells it, `_main`, which is its own raw name.
#[test]
fn a_macho_stub_states_its_import_as_its_slot_names_it() {
    let prog = load("macho_imports");
    let stub = entry(&prog, 0x1000005cc);
    assert_eq!(stub.import.as_deref(), Some("printf"));
    assert_eq!(stub.raw_name(), Some("_printf"));
    assert!(kuna_console::project::is_jump_stub(&prog, 0x1000005cc));
    let main = prog.function_symbol_records().into_iter().find(|r| r.addr == 0x1000005b0 && r.name == "_main");
    let main = main.expect("_main's record");
    assert_eq!(main.origin, Some(NameOrigin::new(NameSource::SymbolTable)));
    assert_eq!(main.raw_name(), Some("_main"));
    assert_eq!(main.binding.as_deref(), Some("global"));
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

/// A CET image's `.plt.sec` entries are stubs of the imports their slots'
/// relocations bind, and so is the `.plt.got` entry that jumps through
/// `__cxa_finalize`'s `GLOB_DAT` slot.
#[test]
fn a_cet_plt_sec_entry_states_its_import() {
    let prog = load("cet_pie_x86_64");
    for (vma, import) in [(0x10c0, "__cxa_finalize"), (0x10d0, "free"), (0x10e0, "fread"), (0x1150, "fwrite")] {
        let stub = entry(&prog, vma);
        assert_eq!(stub.import.as_deref(), Some(import), "{vma:#x}");
        assert_eq!(stub.origin, Some(NameOrigin::new(NameSource::SymbolTable)), "{vma:#x}");
        assert!(kuna_console::project::is_jump_stub(&prog, vma), "{vma:#x}");
    }
    assert_eq!(entry(&prog, 0x1160).import, None, "_start is no stub");
}

/// An AArch64 PLT entry states its import; upstream's shape test for one is
/// public.
#[test]
fn an_aarch64_plt_entry_states_its_import() {
    let prog = load("plt_import_aarch64");
    assert_eq!(entry(&prog, 0x4002e0).import.as_deref(), Some("strfry"));
    assert!(kuna_console::project::is_aarch64_plt_entry(&prog, 0x4002e0));
    assert!(!kuna_console::project::is_aarch64_plt_entry(&prog, 0x400318));
}

/// MinGW's `jmp [slot]` veneers and a hand-built image's `jmp [slot]` thunk
/// state the import their slot holds. `my_lconv_init` is a jump stub by shape,
/// but its jump through `__lconv_init`'s slot is REX-prefixed, the tail call a
/// compiler emits, which the loader binds to no import
/// (`loader/kuna_rexthunk.rs`), so it states none.
#[test]
fn a_pe_import_thunk_states_its_import() {
    let prog = load("pe_imports.exe");
    assert_eq!(entry(&prog, 0x140007240).import.as_deref(), Some("puts"));
    assert_eq!(entry(&prog, 0x140007a08).import.as_deref(), Some("DeleteCriticalSection"));
    let lconv = entry(&prog, 0x1400016a0);
    assert_eq!(lconv.name, "my_lconv_init");
    assert!(kuna_console::project::is_jump_stub(&prog, 0x1400016a0));
    assert_eq!(lconv.import, None);

    let prog = load("importslot_pe_x86_64.exe");
    assert_eq!(entry(&prog, 0x140001000).import.as_deref(), Some("terminate"));
    let slot = prog.import_slot_records().iter().find(|s| s.addr == 0x140002000).cloned().expect("terminate's slot");
    assert_eq!(slot.import.map(|(name, _)| name).as_deref(), Some("terminate"));
    assert_eq!(slot.binding, None, "a PE import states no binding");
}

/// Names the RTTI analysis composes, for a function and for data, are
/// `Composed`; the data ones are listed apart from the loader's symbols.
#[test]
fn an_rtti_name_is_composed() {
    let prog = load("msvc_rtti_x64.exe");
    let vfunc = entry(&prog, 0x140001040);
    assert_eq!(vfunc.name, "Box::vfunc_0");
    assert_eq!(vfunc.origin, Some(NameOrigin::new(NameSource::Composed)));
    let data = prog.data_symbol_records();
    let vftable = data.iter().find(|d| d.name == "Box::vftable").expect("Box::vftable");
    assert_eq!((vftable.addr, vftable.size), (0x140002010, None));
    assert_eq!(vftable.origin, NameOrigin::new(NameSource::Composed));
    assert_eq!(vftable.binding, None);
}

/// A segment keeps the read permission its format states, which the segment
/// flags drop: the PE section without `MEM_READ` is `---`, beside the
/// `r--` header page and `rw-` data.
#[test]
fn a_segment_states_whether_it_may_be_read() {
    let prog = load("readprov_pe_x86_64.exe");
    let access = |vma: u64| {
        let record = prog.segment_records().iter().find(|s| s.vma == vma).cloned();
        let access = record.unwrap_or_else(|| panic!("no segment at {vma:#x}")).access.expect("PE access");
        (access.read, access.write, access.execute)
    };
    assert_eq!(access(0x140006000), (false, false, false), ".sealed");
    assert_eq!(access(0x140000000), (true, false, false), "the header page");
    assert_eq!(access(0x140003000), (true, true, false), ".data");
    let flags = prog.segments().into_iter().find(|s| s.0 == 0x140006000).expect(".sealed's flags").2;
    assert_eq!(flags, kuna_sleigh::loadimage::section_flags::DATA | kuna_sleigh::loadimage::section_flags::READONLY);
}
