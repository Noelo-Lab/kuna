//! End-to-end gate for **applying a function's own DWARF prototype**: a `-g`
//! binary's function renders its source signature — real return type, real
//! parameter types, real parameter names — instead of a data-flow-derived
//! approximation.
//!
//! The gap: the DWARF pass already built a full `PrototypePieces` for every
//! defined `DW_TAG_subprogram` and parked it on the global `FunctionSymbol`, but
//! that snapshot was read only by a *caller* (`ActionDefaultParams` copies a
//! callee's prototype into the call site). A function's own decompile ignored it
//! and re-derived everything from data flow, so `main` — described by
//! `.debug_info` as `int main(int argc, char **argv)` — rendered
//! `undefined16 main(uint4 a0, void *a1)`.
//!
//! The wide bogus return is the same bug's second symptom. With no locked output,
//! return recovery registers a trial per output register the model characterizes
//! (x86-64 gcc: RAX *and* RDX) and the cspec's `join_dual_class` output rule
//! accepts the pair as one 16-byte return — emitted as a `char[16]` whose high
//! half is an uninitialized stack slot. A known `int` return skips that entirely.
//!
//! Fixtures: `dwarf_globals_x86_64` (a small purpose-built `-g` binary) and
//! `regglobal_fmt_x86_64` (GNU coreutils `fmt`, the IDA-parity reference).

use std::path::{Path, PathBuf};

use kuna_base::address::Address;
use kuna_console::assertions::{self, Body, Directive};
use kuna_console::engine::{bootstrap_from_object, ConsoleProgram};
use kuna_console::ifacedecomp::{execute, register_decomp_commands, IfaceDecompData, DECOMPILE_MODULE};
use kuna_console::ifaceterm::ConsoleCommands;
use kuna_decomp::database::PrototypeSource;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn fixture(name: &str) -> PathBuf {
    repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures").join(name)
}

/// Bootstrap the image at `path` and commit the (default-on) DWARF facts.
fn load(path: &Path) -> ConsoleProgram {
    let spec_roots = vec![repo_root().join("specs").to_str().unwrap().to_string()];
    let mut prog = bootstrap_from_object(path.to_str().expect("UTF-8 fixture path"), "", &spec_roots)
        .expect("bootstrap fixture with built processor specs");
    prog.commit_pending_analysis().expect("analysis commit succeeds");
    prog
}

/// Load `bin`, decompile `func`, and return the captured C.
fn decompile(bin: &str, func: &str) -> String {
    let prog = load(&fixture(bin));
    let cmds: Vec<String> =
        [format!("load function {func}"), "decompile".into(), "print C".into()].to_vec();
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

/// `int bump(int n)` — the DWARF parameter NAME (`n`) is the visible delta from
/// the recovered-storage default (`a0`).
#[test]
fn parameter_names_and_types_come_from_dwarf() {
    let code = decompile("dwarf_globals_x86_64", "bump");

    assert!(
        code.contains("bump(int4 n)"),
        "expected the DWARF signature `bump(int4 n)` (typed + named); got:\n{code}",
    );
}

/// `int main(int argc, char **argv)` — return type, both parameter types, and
/// both parameter names.
#[test]
fn main_renders_its_source_signature() {
    let code = decompile("dwarf_globals_x86_64", "main");

    assert!(
        code.contains("main(int4 argc,char **argv)"),
        "expected `main(int4 argc,char **argv)` from DWARF; got:\n{code}",
    );
}

/// The IDA-parity reference. `fmt/main` returned a bogus 16-byte `RAX:RDX` join
/// (`undefined16` + a `char[16]` local whose high half was an uninitialized stack
/// slot) because nothing locked its `int` return. With the DWARF prototype
/// applied the return narrows to the real `int` result, matching IDA Pro's
/// `return (unsigned __int8)v16 ^ 1;`.
#[test]
fn fmt_main_return_narrows_from_the_bogus_register_pair() {
    let code = decompile("regglobal_fmt_x86_64", "main");

    assert!(
        code.contains("main(int4 argc,char **argv)"),
        "expected fmt's DWARF signature for main; got:\n{code}",
    );
    assert!(
        !code.contains("undefined16"),
        "the 16-byte RAX:RDX return join must be gone; got:\n{code}",
    );
    // The local's INDEX is not the contract -- `namestyle angr` numbers locals in
    // declaration order, so any change that declares one more local renumbers every
    // later one.  `callsitestackargs` did exactly that (this function's
    // `__libc_start_main` tail-call gained its real 7th, stack-passed argument), which
    // moved this from `v13` to `v17` with the recovered C otherwise unchanged.  Assert
    // the SHAPE the test is actually about -- a narrowed int return of `<local> ^ 1`.
    let narrowed = code.lines().any(|l| {
        let l = l.trim();
        l.strip_prefix("return v")
            .and_then(|r| r.strip_suffix(" ^ 1;"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    });
    assert!(
        narrowed,
        "expected the narrowed int return (`return v<N> ^ 1;`); got:\n{code}",
    );
    assert!(
        !code.contains("[16]"),
        "the phantom `char[16]` return buffer must be gone; got:\n{code}",
    );
}

#[test]
fn minimal_rust_dwarf_does_not_erase_call_arguments() {
    let code = decompile("rust_minimal_dwarf_x86_64", "call_input");
    assert!(!code.contains("call_input(void)"), "{code}");
    assert!(!code.contains("add_input()"), "{code}");
    assert!(code.contains(" * 3)"), "the computed argument must survive: {code}");
}

#[test]
fn full_rust_dwarf_retains_its_typed_signature() {
    let code = decompile("rust_full_dwarf_x86_64", "call_input");
    assert!(code.contains("uint8 call_input(uint8 value)"), "{code}");
    assert!(code.contains("return add_input(value * 3)"), "{code}");
}

#[test]
fn minimal_rust_names_cannot_borrow_a_libc_signature() {
    let code = decompile("rust_minimal_dwarf_names_x86_64", "call_write");
    assert!(code.contains("rust_writer::write("), "{code}");
    for expression in ["+ 1", "+ 2", "+ 3", "+ 4"] {
        assert!(code.contains(expression), "all four computed arguments must survive: {code}");
    }
}

/// [`load`] the fixture `bin` after `edit` has changed its bytes.
fn load_edited(bin: &str, edit: impl FnOnce(&mut Vec<u8>)) -> ConsoleProgram {
    let mut bytes = std::fs::read(fixture(bin)).expect("read the fixture");
    edit(&mut bytes);
    // The tests of one process run at the same time, and several edit one fixture.
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("kuna_prototype_sources_{}_{count}_{bin}", std::process::id()));
    std::fs::write(&path, bytes).expect("write the edited image");
    let prog = load(&path);
    let _ = std::fs::remove_file(&path);
    prog
}

/// The parameter count and source of the prototype stated for `name`'s entry.
fn stated(prog: &ConsoleProgram, name: &str) -> Option<(usize, PrototypeSource)> {
    let entry = prog.lookup_symbol(name).unwrap_or_else(|| panic!("no {name}"));
    prog.arch().symboltab.stated_prototype(&entry).map(|(pieces, source)| (pieces.intypes.len(), source))
}

/// The engine names what states a prototype: a C function's DWARF, the caller's
/// directive over it, and the library table for an import's stub. A `main` no
/// debug information describes has the C runtime's, which nothing states.
#[test]
fn a_prototype_names_what_states_it() {
    let mut prog = load(&fixture("dwarf_enums_x86_64"));
    assert_eq!(stated(&prog, "apply"), Some((3, PrototypeSource::DebugInfo)));
    declare_apply(&mut prog);
    assert_eq!(stated(&prog, "apply"), Some((1, PrototypeSource::Declared)));

    let prog = load(&fixture("fauxware"));
    assert_eq!(stated(&prog, "puts"), Some((1, PrototypeSource::LibraryTable)));
    assert_eq!(stated(&prog, "main"), None);
}

/// State a one-parameter prototype for `apply` of `dwarf_enums_x86_64`.
fn declare_apply(prog: &mut ConsoleProgram) {
    let raw = "prototype 0x1180 int apply(int only)".to_string();
    let body = Body::Prototype { func: "0x1180".into(), decl: "int apply(int only)".into() };
    prog.set_assertions(vec![Directive { raw, body }]);
    assertions::apply_program_scoped(prog);
}

/// Naming a function `read` leaves a prototype that something states: debug
/// information's, a declaration's, and the table's for the import a stub still reaches.
#[test]
fn a_library_name_replaces_no_stated_prototype() {
    for (declared, expected) in [(false, (3, PrototypeSource::DebugInfo)), (true, (1, PrototypeSource::Declared))] {
        let mut prog = load(&fixture("dwarf_enums_x86_64"));
        if declared {
            declare_apply(&mut prog);
        }
        let entry = prog.lookup_symbol("apply").expect("apply");
        prog.declare_function(entry, Some("read"), 0, kuna_console::engine::NameSource::Declared).expect("the name lands");
        assert_eq!(stated(&prog, "read"), Some(expected));
    }

    let mut prog = load(&fixture("fauxware"));
    let puts = prog.lookup_symbol("puts").expect("puts' stub");
    prog.declare_function(puts.clone(), Some("read"), 0, kuna_console::engine::NameSource::Declared).expect("the name lands");
    let (pieces, source) = prog.arch().symboltab.stated_prototype(&puts).expect("puts' signature");
    assert_eq!((pieces.name.as_str(), pieces.intypes.len(), source), ("puts", 1, PrototypeSource::LibraryTable));
}

/// Overwrite the first `from` in `elf` with `to`, of the same length.
fn overwrite(elf: &mut [u8], from: &[u8], to: &[u8]) {
    let at = elf.windows(from.len()).position(|bytes| bytes == from).expect("the text");
    elf[at..at + to.len()].copy_from_slice(to);
}

/// The table states an import's prototype only where the file ties its symbol to a
/// library the table describes. The edits are to `fauxware`'s `.gnu.version`, whose
/// entries for `strcmp`, `open` and `exit` lie at 0x3f4, 0x3f8 and 0x3fa (1 is the
/// global version), and to its version names.
#[test]
fn an_import_of_no_known_library_states_nothing() {
    let puts = Some((1, PrototypeSource::LibraryTable));
    let exit = puts;
    // `exit` has no version where glibc's functions have one.
    let prog = load_edited("fauxware", |elf| elf[0x3fa] = 1);
    assert_eq!((stated(&prog, "exit"), stated(&prog, "puts")), (None, puts));
    // The same where no version is glibc's, as beside musl.
    let prog = load_edited("fauxware", |elf| {
        elf[0x3fa] = 1;
        overwrite(elf, b"GLIBC_2.2.5", b"OTHER_2.2.5");
    });
    assert_eq!((stated(&prog, "exit"), stated(&prog, "puts")), (exit, puts));
    // Every version names a library of the program's own.
    let prog = load_edited("fauxware", |elf| overwrite(elf, b"libc.so.6", b"libq.so.6"));
    assert_eq!((stated(&prog, "exit"), stated(&prog, "puts")), (None, None));
    // No table defines the version 9.
    let prog = load_edited("fauxware", |elf| elf[0x3f4] = 9);
    assert_eq!((stated(&prog, "exit"), stated(&prog, "puts")), (None, None));
}

/// Two imports of one name are judged each by its own symbol: `open`, renamed to
/// `exit` and without a version, states nothing, and glibc's `exit` still does.
#[test]
fn an_unversioned_import_does_not_silence_a_versioned_one_of_its_name() {
    let prog = load_edited("fauxware", |elf| {
        elf[0x3f8] = 1;
        overwrite(elf, b"\0open\0", b"\0exit\0");
    });
    let mut stubs = prog.function_entries_canonical();
    stubs.retain(|entry| entry.import.as_deref() == Some("exit"));
    stubs.sort_by_key(|entry| entry.addr.get_offset());
    let sources = stubs.iter().map(|entry| prog.arch().symboltab.stated_prototype(&entry.addr).map(|(_, source)| source));
    assert_eq!(sources.collect::<Vec<_>>(), [None, Some(PrototypeSource::LibraryTable)]);
}

/// A stub the image binds to its own function reaches no import, so the table's
/// signature of the name they share is not stated there.
#[test]
fn a_stub_of_the_images_own_function_states_no_library_prototype() {
    let prog = load_edited("pltlocal_aarch64.so", |elf| {
        let (own, table) = (b"send_helper", b"removexattr");
        while let Some(at) = elf.windows(own.len()).position(|bytes| bytes == own) {
            elf[at..at + own.len()].copy_from_slice(table);
        }
    });
    let space = prog.arch().manage().get_default_code_space().expect("code space").clone();
    let stub = Address::new(space, 0x10390);
    assert!(prog.arch().symboltab.stated_prototype(&stub).is_none());
}
