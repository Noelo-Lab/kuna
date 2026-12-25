//! What states each name the engine registers, and the loader's stub, slot,
//! binding and segment access facts, on real images:
//! `ConsoleProgram::function_symbol_records`, `data_symbol_records`,
//! `import_slot_records` and `segment_records`, and `FunctionEntry`'s `origin`
//! and `import`.

use std::path::{Path, PathBuf};

use kuna_console::engine::{bootstrap_from_object, ConsoleProgram, FunctionEntry, NameOrigin, NameSource};
use kuna_decomp::database::PrototypeSource;
use kuna_decomp::dtype::type_metatype::{TYPE_INT, TYPE_PTR, TYPE_UINT};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn fixture(name: &str) -> PathBuf {
    repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures").join(name)
}

fn load(name: &str) -> ConsoleProgram {
    load_path(&fixture(name))
}

fn load_path(path: &Path) -> ConsoleProgram {
    let spec_roots = vec![repo_root().join("specs").to_str().unwrap().to_string()];
    let mut prog = bootstrap_from_object(path.to_str().unwrap(), "", &spec_roots)
        .unwrap_or_else(|e| panic!("bootstrap {}: {}", path.display(), e.explain()));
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

/// Winsock's `recv` and `send` take a pointer-wide `SOCKET` and an `int` length,
/// also in a file that loads Cygwin's C library, which declares both otherwise. The
/// fixture's `MYLIB.dll` becomes `cygwin1.dll`, and its `WS2_32.dll` ordinals 23 and
/// 115 become `recv`'s 16 and `send`'s 19.
#[test]
fn a_winsock_import_takes_windows_signature_beside_cygwin() {
    let mut pe = std::fs::read(fixture("pe_ordinal_i386.exe")).expect("read the fixture");
    let thunks = |first: u32, second: u32| [first.to_le_bytes(), second.to_le_bytes()].concat();
    for (from, to) in [
        (b"MYLIB.dll\0\0\0".to_vec(), b"cygwin1.dll\0".to_vec()),
        (thunks(0x8000_0017, 0x8000_0073), thunks(0x8000_0010, 0x8000_0013)),
    ] {
        let places: Vec<_> = (0..pe.len()).filter(|&at| pe[at..].starts_with(&from)).collect();
        assert!(!places.is_empty());
        for at in places {
            pe[at..at + to.len()].copy_from_slice(&to);
        }
    }
    let path = std::env::temp_dir().join(format!("kuna-winsock-{}.exe", std::process::id()));
    std::fs::write(&path, pe).expect("write the image");
    let prog = load_path(&path);
    std::fs::remove_file(&path).expect("remove the image");
    for (slot, name) in [(0x401010, "recv"), (0x401014, "send")] {
        let slot = entry(&prog, slot);
        assert_eq!(slot.name, name);
        let (pieces, source) = prog.arch().symboltab.stated_prototype(&slot.addr).expect("a stated prototype");
        assert_eq!(source, PrototypeSource::LibraryTable);
        let inputs: Vec<_> = pieces.intypes.iter().map(|ty| ty.get_metatype()).collect();
        assert_eq!(inputs, [TYPE_UINT, TYPE_PTR, TYPE_INT, TYPE_INT], "{name}");
        assert_eq!(pieces.outtype.as_ref().map(|ty| ty.get_metatype()), Some(TYPE_INT), "{name}");
    }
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

/// A Swift vtable slot has no name in the metadata, so the name the pass
/// gives it by position is composed; the unstripped build's symbol at
/// `0x2fe0` is `metafix.Animal.sound()` (`$s7metafix6AnimalC5soundSSyF`,
/// `verify_swiftmetadata.rs`). So are a requirement's positional name and the
/// name of code two witnesses share, and a slot's member that an `@objc`
/// thunk's call names. A metadata accessor's name is the one the demangler
/// gives its symbol (`$s7metafix6AnimalCMa`).
#[test]
fn a_swift_slot_name_is_composed() {
    let prog = load("swift_metadata_elf");
    let named = |vma: u64| {
        let e = entry(&prog, vma);
        (e.name, e.origin.map(|o| o.source))
    };
    assert_eq!(named(0x2fe0), ("metafix.Animal.vtable#4.method".into(), Some(NameSource::Composed)));
    assert_eq!(named(0x2a10), ("<metafix.Square:metafix.Shape>.requirement#0".into(), Some(NameSource::Composed)));
    assert_eq!(named(0x2b20), ("metafix.Point.destroy_value_witness.merged#2".into(), Some(NameSource::Composed)));
    assert_eq!(named(0x30d0), ("metafix.Animal.type_metadata_accessor".into(), Some(NameSource::RuntimeMetadata)));

    // A slot an `@objc` thunk names takes the selector: `addFrame(timestamp:label:)`
    // is `addFrameWithTimestamp:label:` here (the fixture README's pinned VMAs).
    // No table of this `-x` image holds that name, so it is composed too.
    let prog = load("macho_swift_objcthunk_arm64");
    let named = |vma: u64| {
        let e = entry(&prog, vma);
        (e.name, e.origin.map(|o| o.source))
    };
    assert_eq!(named(0x4410), ("objcfix.Replay.addFrameWithTimestamp:label:".into(), Some(NameSource::Composed)));
    assert_eq!(named(0x4060), ("objcfix.Replay.scrollView.getter".into(), Some(NameSource::Composed)));
    assert_eq!(named(0x4740), ("objcfix.Replay.type_metadata_accessor".into(), Some(NameSource::RuntimeMetadata)));
}

/// A stated name spelled like a placeholder outranks a composed one: at
/// `swift_metadata_elf`'s `0x2fe0`, a symbol `sub_cafe` is reported before the
/// slot's `metafix.Animal.vtable#4.method`, which stays an alias.
#[test]
fn a_stated_sub_name_outranks_a_composed_one() {
    let mut prog = load("swift_metadata_elf");
    let composed = entry(&prog, 0x2fe0);
    assert_eq!(composed.origin.as_ref().map(|o| o.source), Some(NameSource::Composed));
    prog.register_symbol("sub_cafe", composed.addr.clone(), NameOrigin::new(NameSource::SymbolTable));
    let stated = entry(&prog, 0x2fe0);
    assert_eq!((stated.name.as_str(), stated.origin.map(|o| o.source)), ("sub_cafe", Some(NameSource::SymbolTable)));
    assert!(stated.aliases.iter().any(|alias| alias == "metafix.Animal.vtable#4.method"), "{:?}", stated.aliases);
}

/// A declaration without a name at a namespaced function registers its
/// display name, which drops the scope the record's source spells: RTTI's
/// composed `Box::vfunc_0` is declared as `vfunc_0` and keeps that spelling.
/// A record that keeps its mangled spelling keeps it.
#[test]
fn a_shortened_display_name_keeps_the_qualified_spelling() {
    let declare = |fixture: &str, vma: u64| {
        let mut prog = load(fixture);
        let space = prog.arch().manage().get_default_code_space().expect("code space").clone();
        let addr = kuna_base::address::Address::new(std::rc::Rc::clone(&space), vma);
        prog.declare_function(addr, None, 0, NameSource::Declared).expect("the declaration is accepted");
        entry(&prog, vma)
    };
    let vfunc = declare("msvc_rtti_x64.exe", 0x140001040);
    assert_eq!(vfunc.name, "vfunc_0");
    assert_eq!(vfunc.origin.as_ref().map(|o| o.source), Some(NameSource::Composed));
    assert_eq!(vfunc.raw_name(), Some("Box::vfunc_0"));
    let baz = declare("cpp_mangled_x86_64", 0x401136);
    assert_eq!(baz.raw_name(), Some("_ZN3foo3Bar3bazEi"));
}

/// An Objective-C method label shows a Swift class by its demangled name and
/// keeps the runtime's spelling of it; an ivar offset label is one the pass
/// composes, beside the variable's own `OBJC_IVAR_$_` symbol.
#[test]
fn an_objc_label_keeps_the_runtime_spelling() {
    let prog = load("macho_swift_names_arm64");
    let records = prog.function_symbol_records();
    let greet = records.iter().find(|r| r.name == "-[main.Greeter greet:]").expect("-[main.Greeter greet:]");
    assert_eq!(greet.addr, 0x1000005f0);
    assert_eq!(greet.origin.as_ref().map(|o| o.source), Some(NameSource::RuntimeMetadata));
    assert_eq!(greet.raw_name(), Some("-[_TtC4main7Greeter greet:]"));

    let prog = load("macho_swift_objcthunk_arm64");
    let records = prog.function_symbol_records();
    let scroll = records.iter().find(|r| r.name == "-[objcfix.Replay scrollView]").expect("-[objcfix.Replay scrollView]");
    assert_eq!(scroll.raw_name(), Some("-[_TtC7objcfix6Replay scrollView]"));
    let data = prog.data_symbol_records();
    let ivar = data.iter().find(|d| d.name == "objcfix.Replay::scrollView").expect("objcfix.Replay::scrollView");
    assert_eq!((ivar.addr, ivar.origin.source), (0xc000, NameSource::Composed));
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

/// A name the sanitizer rewrites keeps the spelling its source states: under
/// `symbolnamechars ident`, the stripped Go 1.16 fixture's pclntab name
/// `main.add3` is registered `main_add3`.
#[test]
fn a_sanitized_analysis_name_keeps_its_sources_spelling() {
    use kuna_console::engine::Bootstrap;
    use kuna_decomp::kuna_loadoptions::LoadOptions;
    use kuna_decomp::kuna_symbolnamechars::NameChars;

    let root = repo_root();
    let specs = vec![root.join("specs").to_str().unwrap().to_string()];
    let path = root.join("decompiler/crates/kuna-analysis/tests/fixtures/go116_stackabi_x86_64");
    let options = LoadOptions { symbolnamechars: NameChars::Ident, ..LoadOptions::default() };
    let mut prog = Bootstrap::new(&specs)
        .options(&options)
        .object(path.to_str().unwrap())
        .unwrap_or_else(|e| panic!("bootstrap: {}", e.explain()));
    prog.commit_pending_analysis().expect("analysis commit succeeds");
    let records = prog.function_symbol_records();
    let add3 = records.iter().find(|r| r.name == "main_add3").expect("main_add3");
    assert_eq!(add3.origin.as_ref().map(|o| o.source), Some(NameSource::DebugInfo));
    assert_eq!(add3.raw_name(), Some("main.add3"));
    assert!(records.iter().all(|r| r.name != "main.add3"), "every pclntab name is sanitized");
}

/// One defined symbol of a fixture's symbol table.
struct TableSymbol {
    addr: u64,
    spelling: String,
    size: u64,
    /// The binding, read as the loader reads it.
    binding: &'static str,
    /// Whether the image exports it: dynamic scope (a Mach-O `N_EXT` symbol
    /// that is not `N_PEXT`).
    exported: bool,
}

/// Fixture `name`'s defined symbol-table symbols of `kind`, in table order.
fn table_symbols(name: &str, kind: object::SymbolKind) -> Vec<TableSymbol> {
    table_symbols_where(name, |k| k == kind)
}

/// Fixture `name`'s defined symbol-table symbols whose kind `keep` accepts, in
/// table order.
fn table_symbols_where(name: &str, keep: impl Fn(object::SymbolKind) -> bool) -> Vec<TableSymbol> {
    use object::{Object, ObjectSymbol};
    let path = repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures").join(name);
    let bytes = std::fs::read(path).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    file.symbols()
        .filter(|s| keep(s.kind()) && !s.is_undefined())
        .filter_map(|s| {
            let spelling = s.name().ok().filter(|n| !n.is_empty())?.to_owned();
            let binding = if s.is_weak() {
                "weak"
            } else if s.is_local() {
                "local"
            } else if s.is_global() {
                "global"
            } else {
                "unknown"
            };
            let exported = s.scope() == object::SymbolScope::Dynamic;
            Some(TableSymbol { addr: s.address(), spelling, size: s.size(), binding, exported })
        })
        .collect()
}

/// The distinct spellings of `symbols` at each address that holds more than
/// one, in table order.
fn shared_spellings(symbols: &[TableSymbol]) -> std::collections::BTreeMap<u64, Vec<String>> {
    let mut at: std::collections::BTreeMap<u64, Vec<String>> = std::collections::BTreeMap::new();
    for symbol in symbols {
        let list = at.entry(symbol.addr).or_default();
        if !list.contains(&symbol.spelling) {
            list.push(symbol.spelling.clone());
        }
    }
    at.retain(|_, list| list.len() > 1);
    at
}

/// Identical-code folding puts one generic function's instances at one entry
/// under spellings the loader names alike: Rust's `RawVec<T,A>::grow_one`
/// instances differ only in their hash. Every spelling the symbol table gives
/// an entry it shares keeps a record of its own.
#[test]
fn each_spelling_at_a_folded_entry_has_its_record() {
    let fixture = "rust_fmt_result_real_x86_64";
    let shared = shared_spellings(&table_symbols(fixture, object::SymbolKind::Text));
    let prog = load(fixture);
    let records = prog.function_symbol_records();
    let mut named_alike = 0;
    for (&addr, spellings) in &shared {
        let mut names = std::collections::BTreeSet::new();
        for spelling in spellings {
            let with: Vec<_> =
                records.iter().filter(|r| r.addr == addr && r.raw_name() == Some(spelling.as_str())).collect();
            assert_eq!(with.len(), 1, "{spelling} at {addr:#x}: {with:?}");
            names.insert(with[0].name.as_str());
        }
        named_alike += usize::from(names.len() < spellings.len());
    }
    let expected: usize = shared.values().map(Vec::len).sum();
    let listed = records
        .iter()
        .filter(|r| shared.get(&r.addr).is_some_and(|at| at.iter().any(|s| r.raw_name() == Some(s.as_str()))))
        .count();
    assert_eq!(listed, expected, "one record per spelling at the {} shared entries", shared.len());
    assert!(named_alike > 0, "the fixture folds instances the loader names alike");
}

/// A symbol table can give one data object several names: glibc's `environ`,
/// `_environ` and `__environ`, or two switch tables folded into one
/// (`CSWTCH.102`, `CSWTCH.103`). Every name keeps a record of its own with its
/// own size and binding, and each but the first the table gives the address is
/// marked a loader alias.
#[test]
fn each_name_of_a_shared_data_object_has_its_record() {
    let fixture = "mcount_x86_64";
    let table: Vec<_> =
        table_symbols(fixture, object::SymbolKind::Data).into_iter().filter(|s| s.size > 0).collect();
    let shared = shared_spellings(&table);
    for stated in [["environ", "__environ"], ["CSWTCH.102", "CSWTCH.103"]] {
        assert!(
            shared.values().any(|at| stated.iter().all(|n| at.iter().any(|s| s == n))),
            "the table gives {stated:?} one address"
        );
    }
    let prog = load(fixture);
    let records = prog.data_symbol_records();
    for (&addr, spellings) in &shared {
        for (index, spelling) in spellings.iter().enumerate() {
            let with: Vec<_> = records.iter().filter(|r| r.addr == addr && r.raw_name() == spelling).collect();
            assert_eq!(with.len(), 1, "{spelling} at {addr:#x}: {with:?}");
            let symbol = table.iter().find(|s| s.addr == addr && &s.spelling == spelling).unwrap();
            assert_eq!(with[0].size, Some(symbol.size), "{spelling}");
            assert_eq!(with[0].binding.as_deref(), Some(symbol.binding), "{spelling}");
            assert_eq!(with[0].origin.source, NameSource::SymbolTable, "{spelling}");
            assert_eq!(with[0].loader_alias, index > 0, "{spelling}: marked only after the table's first name at {addr:#x}");
        }
    }
    let expected: usize = shared.values().map(Vec::len).sum();
    let listed =
        records.iter().filter(|r| shared.get(&r.addr).is_some_and(|at| at.iter().any(|s| r.raw_name() == s))).count();
    assert_eq!(listed, expected, "one record per name at the {} shared addresses", shared.len());
}

/// A Mach-O dylib lists each data name it exports in its export trie as well
/// as its symbol table, so a lookup resolves a later name the flag marks: the
/// flag states where a name stands in the table, not what uses it. Each dylib
/// exports several names at one address: `_$s4objt3SymCN` and
/// `_OBJC_CLASS_$__TtC4objt3Sym` name one Swift class, and six key-path
/// property descriptors share one. An `nlist` states no size, and no later name
/// is installed. The table is read as the loader reads a Mach-O image's data:
/// each defined symbol outside code, whatever kind `object` gives it.
#[test]
fn a_later_data_name_is_marked_though_a_macho_export_resolves_it() {
    use object::SymbolKind;
    for fixture in ["macho_swift_objcthunk_inlined_arm64", "swift_outlined_macho"] {
        let table =
            table_symbols_where(fixture, |k| !matches!(k, SymbolKind::Text | SymbolKind::Section | SymbolKind::File));
        let shared = shared_spellings(&table);
        let prog = load(fixture);
        let records = prog.data_symbol_records();
        let installed = prog.global_data_symbols();
        let mut marked_exports = 0;
        for (&addr, spellings) in &shared {
            for (index, spelling) in spellings.iter().enumerate() {
                let with: Vec<_> = records.iter().filter(|r| r.addr == addr && r.raw_name() == spelling).collect();
                assert_eq!(with.len(), 1, "{fixture}: {spelling} at {addr:#x}: {with:?}");
                let record = with[0];
                let symbol = table.iter().find(|s| s.addr == addr && &s.spelling == spelling).unwrap();
                assert_eq!(record.size, None, "{fixture}: {spelling}");
                assert_eq!(record.binding.as_deref(), Some(symbol.binding), "{fixture}: {spelling}");
                assert_eq!(
                    record.loader_alias,
                    index > 0,
                    "{fixture}: {spelling}: marked only after the table's first name at {addr:#x}"
                );
                if symbol.exported {
                    assert_eq!(prog.lookup_data_alias(spelling), Some(addr), "{fixture}: {spelling} is exported");
                }
                if record.loader_alias {
                    marked_exports += usize::from(symbol.exported);
                    assert!(
                        installed.iter().all(|(name, at, _)| *at != addr || name != &record.name),
                        "{fixture}: {spelling} is installed at {addr:#x}"
                    );
                }
            }
        }
        assert!(marked_exports > 0, "{fixture} exports a later name at an address it shares: {shared:?}");
    }
}

/// A DLL with no COFF symbol table names its exported data only in its export
/// table: each named data export has a record, with no size and no binding,
/// which the table states neither of. `pe_dataexport_x86_64.dll` exports
/// `exported_counter` a second time as `counter_alias`, and the later name in
/// the table's order is marked. A lookup resolves every one.
#[test]
fn a_pe_data_export_has_a_record() {
    use object::{Object, ObjectSection};
    let fixture = "pe_dataexport_x86_64.dll";
    let path = repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures").join(fixture);
    let bytes = std::fs::read(path).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    assert_eq!(file.symbols().count(), 0, "no COFF symbol table");
    let code: Vec<(u64, u64)> = file
        .sections()
        .filter(|s| s.kind() == object::SectionKind::Text)
        .map(|s| (s.address(), s.size()))
        .collect();
    let exports: Vec<(u64, String)> = file
        .exports()
        .unwrap()
        .into_iter()
        .filter(|e| !code.iter().any(|&(lo, size)| e.address() >= lo && e.address() - lo < size))
        .map(|e| (e.address(), String::from_utf8(e.name().to_vec()).unwrap()))
        .collect();
    assert_eq!(exports.len(), 3, "{exports:?}");
    let prog = load(fixture);
    let records = prog.data_symbol_records();
    let mut named = std::collections::BTreeSet::new();
    for (addr, spelling) in &exports {
        let with: Vec<_> = records.iter().filter(|r| r.addr == *addr && r.raw_name() == spelling).collect();
        assert_eq!(with.len(), 1, "{spelling} at {addr:#x}: {with:?}");
        assert_eq!(with[0].size, None, "{spelling}");
        assert_eq!(with[0].binding, None, "{spelling}");
        assert_eq!(with[0].origin.source, NameSource::SymbolTable, "{spelling}");
        assert_eq!(with[0].loader_alias, !named.insert(*addr), "{spelling}: marked after the table's first name at {addr:#x}");
        assert_eq!(prog.lookup_data_alias(spelling), Some(*addr), "{spelling}");
    }
    assert!(named.len() < exports.len(), "one address has two names");
}

/// An ELF image's data marker has a data record and no name: `ld.lld`
/// defines `_DYNAMIC` in `gnu_unique_x86_64.so` as a local symbol of no type
/// at `.dynamic`, and its record states no size, the binding `local` and no
/// mark, at the address the image's data symbols move to. Nothing installs
/// it, and no lookup resolves it.
#[test]
fn an_elf_data_marker_has_a_record_and_no_name() {
    use object::{Object, ObjectSymbol};
    let fixture = "gnu_unique_x86_64.so";
    let path = repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures").join(fixture);
    let bytes = std::fs::read(path).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    let at = |name: &str| {
        let symbol = file.symbols().find(|s| s.name().is_ok_and(|n| n == name)).unwrap_or_else(|| panic!("{name} in .symtab"));
        (symbol.address(), symbol.kind())
    };
    let (dynamic, kind) = at("_DYNAMIC");
    assert_eq!(kind, object::SymbolKind::Unknown, "_DYNAMIC has no type");
    let (counter, _) = at("plain_counter");
    let prog = load(fixture);
    let records = prog.data_symbol_records();
    let plain = records.iter().find(|r| r.raw_name() == "plain_counter").expect("plain_counter");
    let moved = plain.addr.wrapping_sub(counter);
    let marker: Vec<_> = records.iter().filter(|r| r.raw_name() == "_DYNAMIC").collect();
    assert_eq!(marker.len(), 1, "{marker:?}");
    assert_eq!(marker[0].addr, dynamic.wrapping_add(moved), "{marker:?}");
    assert_eq!(marker[0].size, None);
    assert_eq!(marker[0].binding.as_deref(), Some("local"));
    assert_eq!(marker[0].origin.source, NameSource::SymbolTable);
    assert!(!marker[0].loader_alias, "nothing else names .dynamic");
    assert_eq!(prog.lookup_data_alias("_DYNAMIC"), None);
    assert!(prog.global_data_symbols().iter().all(|(name, ..)| name != "_DYNAMIC"), "installed nowhere");
}

/// A variable only debug information names keeps its address ahead of a data
/// marker: `strippedlocals_x86_64` is linked with `ld -x`, which drops the
/// local `counter` and `total` from `.symtab` and keeps their DWARF, and the
/// linker's `__bss_start` and `_edata` sit on the first byte of one of them.
/// The variable's record is unmarked, both markers' are marked, so a store
/// that keeps one name per address keeps the variable's.
#[test]
fn a_variable_only_debug_information_names_keeps_its_address_ahead_of_a_marker() {
    let prog = load("strippedlocals_x86_64");
    let records = prog.data_symbol_records();
    let at = |name: &str| {
        let named: Vec<_> = records.iter().filter(|r| r.raw_name() == name).collect();
        assert_eq!(named.len(), 1, "{name}: {records:?}");
        named[0]
    };
    let bss = at("__bss_start");
    let described: Vec<_> = records
        .iter()
        .filter(|r| r.addr == bss.addr && r.origin.source == NameSource::DebugInfo)
        .collect();
    assert_eq!(described.len(), 1, "{records:?}");
    assert!(matches!(described[0].raw_name(), "counter" | "total"), "{described:?}");
    assert_eq!(described[0].size, Some(4));
    assert!(!described[0].loader_alias, "{described:?}");
    for marker in [bss, at("_edata")] {
        assert_eq!(marker.addr, described[0].addr);
        assert_eq!(marker.size, None);
        assert_eq!(marker.origin.source, NameSource::SymbolTable);
        assert!(marker.loader_alias, "{marker:?}");
    }
}

/// An ELF symbol's binding is its own `st_info`'s: a `STB_GNU_UNIQUE` object
/// reads `unknown`, not `global`, in a relocatable object and in a linked
/// shared object alike (`gnu_unique_x86_64.o`, `.so`, from `gnu_unique.s`).
#[test]
fn an_elf_binding_the_records_cannot_state_is_unknown() {
    use object::{Object, ObjectSymbol};
    for fixture in ["gnu_unique_x86_64.o", "gnu_unique_x86_64.so"] {
        let path = repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures").join(fixture);
        let bytes = std::fs::read(path).unwrap();
        let file = object::File::parse(&*bytes).unwrap();
        let expected: Vec<(String, &str)> = file
            .symbols()
            .filter(|s| s.kind() == object::SymbolKind::Data && !s.is_undefined())
            .map(|s| {
                let object::SymbolFlags::Elf { st_info, .. } = s.flags() else { panic!("an ELF symbol") };
                let binding = match st_info >> 4 {
                    object::elf::STB_LOCAL => "local",
                    object::elf::STB_GLOBAL => "global",
                    object::elf::STB_WEAK => "weak",
                    _ => "unknown",
                };
                (s.name().unwrap().to_string(), binding)
            })
            .collect();
        assert!(expected.iter().any(|(_, b)| *b == "unknown"), "{fixture} has a STB_GNU_UNIQUE object");
        assert!(expected.iter().any(|(_, b)| *b == "global"), "{fixture} has a STB_GLOBAL object");
        let prog = load(fixture);
        let records = prog.data_symbol_records();
        for (name, binding) in &expected {
            let record = records.iter().find(|r| r.raw_name() == name).unwrap_or_else(|| panic!("{fixture}: {name}"));
            assert_eq!(record.binding.as_deref(), Some(*binding), "{fixture}: {name}");
        }
    }
}

/// `strip` overwrote the stub's and the slot's indirect-symbol entries of
/// `macho_stubs_stripped_arm64` with `INDIRECT_SYMBOL_LOCAL | ABS`, and the
/// slot's chained bind still names the import (`dyld_info -fixups`: the
/// `__got` slot at 0x100004000 binds `libSystem/___chkstk_darwin`). The stub's
/// entry and the slot's record state that import alike, so they join by name.
#[test]
fn a_chained_bind_names_a_stripped_stubs_import_and_its_slot() {
    let prog = load("macho_stubs_stripped_arm64");
    assert_eq!(entry(&prog, 0x100000520).import.as_deref(), Some("__chkstk_darwin"));
    let slot = prog.import_slot_records().iter().find(|s| s.addr == 0x100004000).expect("the slot's record");
    let (name, origin) = slot.import.as_ref().expect("the slot's import");
    assert_eq!(name, "__chkstk_darwin");
    assert_eq!(origin.raw_name(name), "___chkstk_darwin");
    assert_eq!(origin.source, NameSource::SymbolTable);
    assert_eq!(slot.binding, Some("global"), "the chained import is not a weak import");
}
