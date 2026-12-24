//! End-to-end gate for the Mach-O `LC_MAIN` entry routine: it is named `main`,
//! and the C runtime's `int main(int argc, char **argv)` names and types only
//! the parameters its body reads, locking no input (P1 program prep).
//!
//! Fixtures: `macho_stripped_main` and the image it is derived from,
//! `macho_imports`. They are the same 16688-byte executable, differing only in
//! whether the defined-symbol names are present
//! (`macho_stripped_main.py` carries the transform). `LC_MAIN` states
//! `entryoff = 0x5b0` in both, so `0x1000005b0` is the program's `main` either
//! way — in one of them the symbol table says so, in the other only the load
//! command does. Before the pass the stripped image's entry was one more
//! `sub_<addr>` in an inventory of them, with one anonymous recovered slot.
//!
//! The second test is the guard that keeps this from overwriting better
//! knowledge: the un-stripped twin names that same address `_main` from its own
//! symbol table, and the pass leaves it alone.
//!
//! `tests/fixtures/macho-lc-main` holds the linker rule's images: `main` is a
//! fact only where Apple's, LLVM's or Zig's linker took its default entry `_main`.
//! Its C images, linked by the first two and stripped, are named `main` by the
//! `LC_MAIN` convention, including the one linked with `-e _other` (the
//! limit). Its Go images keep the runtime's own entry name. Last, a name a
//! source states outranks a made-up one at the same entry.

use std::path::PathBuf;

use kuna_console::engine::{bootstrap_from_object, ConsoleProgram, FunctionEntry, NameOrigin, NameSource};
use kuna_console::ifacedecomp::{
    execute, register_decomp_commands, IfaceDecompData, DECOMPILE_MODULE,
};
use kuna_console::ifaceterm::ConsoleCommands;

/// `LC_MAIN`'s entry: `__TEXT.vmaddr (0x100000000) + entryoff (0x5b0)`.
const ENTRY: &str = "sub_1000005b0";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn bootstrap(fixture: &str) -> ConsoleProgram {
    bootstrap_path(repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures").join(fixture))
}

/// A file of `tests/fixtures/macho-lc-main` (its README holds each build).
fn bootstrap_lc_main(fixture: &str) -> ConsoleProgram {
    bootstrap_path(repo_root().join("tests/fixtures/macho-lc-main").join(fixture))
}

fn bootstrap_path(bin: PathBuf) -> ConsoleProgram {
    let specs = repo_root().join("specs");
    let spec_roots = vec![specs.to_str().unwrap().to_string()];
    let mut prog = bootstrap_from_object(bin.to_str().unwrap(), "", &spec_roots)
        .expect("bootstrap fixture with built processor specs");
    prog.commit_pending_analysis().expect("analysis commit succeeds");
    prog
}

fn decompile(prog: ConsoleProgram, name: &str) -> String {
    decompile_counted(prog, name).0
}

/// The console's output, and how many times the decompile pipeline ran for it.
fn decompile_counted(prog: ConsoleProgram, name: &str) -> (String, u32) {
    let cmds: Vec<String> = [format!("load function {name}"), "decompile".into(), "print C".into()]
        .into_iter()
        .collect();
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
    let data = status.get_data_mut(DECOMPILE_MODULE).unwrap();
    let dcp = data.as_any_mut().downcast_mut::<IfaceDecompData>().unwrap();
    let actions = &dcp.conf.as_ref().unwrap().arch().allacts;
    let runs = actions.get_current().unwrap().base().count_tests;
    (status.optr.clone(), runs)
}

/// The load command's own claim is applied: the name, and the runtime's names
/// for what the body reads. This `main` reads `argc` and never `argv`, so it
/// declares `argc` alone.
#[test]
fn the_lc_main_entry_is_named_main() {
    let prog = bootstrap("macho_stripped_main");
    assert!(
        prog.lookup_symbol("main").is_some(),
        "the LC_MAIN entry must be named main"
    );
    let body = decompile(prog, "main");
    assert!(
        !body.contains(&format!("{ENTRY}(")),
        "the anonymous name must be gone from the declaration; got:\n{body}"
    );
    // Names, not spellings: the printed type words depend on the `ctypes` policy
    // (`int4` in the console, `int` under the CLI default), while the slot names
    // and their order are what this pass actually asserts.
    for want in ["main", "argc"] {
        assert!(body.contains(want), "the {want} slot must be declared; got:\n{body}");
    }
    assert!(!body.contains("argv"), "the convention adds no parameter the body does not read; got:\n{body}");
    assert!(
        !body.contains("a0"),
        "and the anonymous slot the body recovered must have been named, not \
         duplicated; got:\n{body}"
    );
}

/// The guard: the un-stripped twin names that same address `_main` out of its own
/// symbol table, and that name wins — the pass never overwrites a name the
/// image supplied.
#[test]
fn a_named_entry_keeps_its_own_name() {
    let prog = bootstrap("macho_imports");
    assert!(prog.lookup_symbol("_main").is_some(), "the image's own _main must survive");
    assert!(
        prog.lookup_symbol("main").is_none(),
        "the pass must not claim an entry that already carries a symbol"
    );
}

fn entry_at(prog: &ConsoleProgram, vma: u64) -> FunctionEntry {
    prog.function_entries_canonical()
        .into_iter()
        .find(|entry| entry.addr.get_offset() == vma)
        .unwrap_or_else(|| panic!("no entry at {vma:#x}"))
}

fn named(entry: &FunctionEntry) -> (&str, Option<NameSource>) {
    (entry.name.as_str(), entry.origin.as_ref().map(|origin| origin.source))
}

/// The convention's `main` has a source of its own, not a composed name's.
/// LLVM's `ld64.lld` linked this image (tool `LLD`).
#[test]
fn the_lc_main_name_has_its_own_source() {
    let prog = bootstrap("macho_stripped_main");
    assert_eq!(named(&entry_at(&prog, 0x1000005b0)), ("main", Some(NameSource::LcMainConvention)));
}

/// Apple's `ld` linked this image (tool `LD`) with its default entry `_main`:
/// stripped, its `LC_MAIN` entry is `main` by the convention, and `other`
/// beside it stays a placeholder.
#[test]
fn an_apple_ld_entry_is_main_by_the_convention() {
    let prog = bootstrap_lc_main("c-x86_64-stripped");
    assert_eq!(named(&entry_at(&prog, 0x100000350)), ("main", Some(NameSource::LcMainConvention)));
    assert_eq!(entry_at(&prog, 0x100000340).name, "sub_100000340");
}

/// The limit: linked with `-e _other`, the image's `LC_MAIN` entry is `other`,
/// and nothing in the image records `-e`, so it is named `main` all the same.
#[test]
fn an_entry_linked_with_e_is_main_all_the_same() {
    let prog = bootstrap_lc_main("c-x86_64-entry-other-stripped");
    assert_eq!(named(&entry_at(&prog, 0x100000340)), ("main", Some(NameSource::LcMainConvention)));
    assert_eq!(entry_at(&prog, 0x100000350).name, "sub_100000350");
}

/// The convention names the `-e _other` image's entry `main`, but it is
/// `other(int argc)`: the runtime's two inputs are not locked on it, so the
/// decompile reports no input lock and declares the one parameter the body
/// reads.
#[test]
fn the_convention_locks_no_input() {
    let mut prog = bootstrap_lc_main("c-x86_64-entry-other-stripped");
    let entry = entry_at(&prog, 0x100000340);
    let result = kuna_console::project::decompile_targets(&mut prog, vec![entry], false, true, false);
    let [result] = &result[..] else { panic!("one result") };
    assert_eq!(result.error, None);
    assert_eq!(result.input_locked, Some(false));
    let proto = result.proto.as_deref().expect("a prototype");
    assert!(proto.contains("main(") && proto.contains("argc"), "{proto}");
    assert!(!proto.contains(','), "one parameter: {proto}");
}

/// A `main` that reads all three of the runtime's arguments (`envp.c`, built
/// for x86-64 and arm64, stripped) declares all three, named and typed, with
/// no input locked. Declared with two, its body read one runtime argument too
/// many, and it printed `int main(int a0,long a1,char **a2)` (`unsigned long`
/// on arm64).
#[test]
fn a_main_that_reads_envp_declares_it() {
    for (fixture, vma) in [("c-x86_64-envp-stripped", 0x100000560), ("c-arm64-envp-stripped", 0x100000568)] {
        let mut prog = bootstrap_lc_main(fixture);
        let entry = entry_at(&prog, vma);
        assert_eq!(named(&entry), ("main", Some(NameSource::LcMainConvention)), "{fixture}");
        let result = kuna_console::project::decompile_targets(&mut prog, vec![entry], false, true, false);
        let [result] = &result[..] else { panic!("{fixture}: one result") };
        assert_eq!(result.error, None, "{fixture}");
        assert_eq!(result.input_locked, Some(false), "{fixture}");
        let proto = result.proto.as_deref().expect("a prototype");
        assert!(proto.contains("main(") && !proto.contains("unsigned long main("), "{fixture}: {proto}");
        for name in ["argc", "argv", "envp"] {
            assert!(proto.contains(name), "{fixture}: {name} in {proto}");
        }
        for anonymous in ["a0", "a1", "a2"] {
            assert!(!proto.contains(anonymous), "{fixture}: {anonymous} in {proto}");
        }
    }
}

/// A `main` whose reads are not the first runtime arguments keeps their names:
/// one that reads `argv` alone, in an image built for macOS 10.11 (so with
/// `LC_VERSION_MIN_MACOSX` and no `LC_BUILD_VERSION`), and one that reads
/// `argc` and `envp`. The unlocked seed names nothing there, and left at that
/// they printed `unsigned long main(unsigned long a0,void *a1)`.
#[test]
fn a_main_that_skips_an_argument_is_declared_through_the_last_it_reads() {
    for (fixture, names, unread, call) in [
        ("c-x86_64-argv-stripped", &["argc", "argv"][..], "envp", "argv[1]"),
        ("c-arm64-argc-envp-stripped", &["argc", "argv", "envp"][..], "a0", "= *envp"),
    ] {
        let prog = bootstrap_lc_main(fixture);
        let addr = prog.lookup_symbol("main").unwrap_or_else(|| panic!("{fixture}: main is named"));
        assert_eq!(named(&entry_at(&prog, addr.get_offset())).1, Some(NameSource::LcMainConvention), "{fixture}");
        let body = decompile(prog, "main");
        for name in names {
            assert!(body.contains(name), "{fixture}: {name} in:\n{body}");
        }
        assert!(!body.contains(unread), "{fixture}: {unread} in:\n{body}");
        assert!(body.contains(call), "{fixture}: {call} in:\n{body}");
    }
}

/// Go's darwin/arm64 `LC_MAIN` entry is the runtime's `_rt0_arm64_darwin`,
/// which `pclntab` names. Stripped, that is its only name, and before the
/// linker rule the made-up `main` displaced it. Unstripped, the symbol
/// table's own spelling, `__rt0_arm64_darwin`, is an alias of it.
#[test]
fn a_go_entry_keeps_the_runtime_name() {
    for fixture in ["go-arm64-stripped", "go-arm64"] {
        let prog = bootstrap_lc_main(fixture);
        let entry = entry_at(&prog, 0x10006eca0);
        assert_eq!(named(&entry), ("_rt0_arm64_darwin", Some(NameSource::DebugInfo)), "{fixture}");
        assert!(!entry.aliases.iter().any(|alias| alias == "main"), "{fixture}: {:?}", entry.aliases);
        assert!(prog.lookup_symbol("main").is_none(), "{fixture}");
    }
    let entry = entry_at(&bootstrap_lc_main("go-arm64"), 0x10006eca0);
    assert!(entry.aliases.iter().any(|alias| alias == "__rt0_arm64_darwin"), "{:?}", entry.aliases);
}

/// A guard, not a regression test: Go's darwin/amd64 image starts at
/// `LC_UNIXTHREAD`'s `rip` and has no `LC_MAIN`, so `machomain` never runs on
/// it, and this held before the linker rule too. Its entry keeps the
/// `pclntab` name.
#[test]
fn a_go_amd64_entry_keeps_the_runtime_name() {
    let prog = bootstrap_lc_main("go-amd64-stripped");
    assert_eq!(named(&entry_at(&prog, 0x10747e0)), ("_rt0_amd64_darwin", Some(NameSource::DebugInfo)));
    assert!(prog.lookup_symbol("main").is_none());
}

/// A name a source states outranks a made-up one at the same entry, whatever
/// the two are spelled: the shorter, composed `a` and the convention's `b`
/// stay aliases of the symbol table's name.
#[test]
fn a_stated_name_outranks_a_made_up_one() {
    let mut prog = bootstrap("macho_imports");
    let stated = entry_at(&prog, 0x1000005b0);
    assert_eq!(stated.origin.as_ref().map(|origin| origin.source), Some(NameSource::SymbolTable));
    prog.register_symbol("a", stated.addr.clone(), NameOrigin::new(NameSource::Composed));
    prog.register_symbol("b", stated.addr.clone(), NameOrigin::new(NameSource::LcMainConvention));
    let entry = entry_at(&prog, 0x1000005b0);
    assert_eq!(named(&entry), (stated.name.as_str(), Some(NameSource::SymbolTable)));
    for made_up in ["a", "b"] {
        assert!(entry.aliases.iter().any(|alias| alias == made_up), "{made_up}: {:?}", entry.aliases);
    }
}

/// A stated name spelled like a placeholder is still a stated name: the sort
/// asks a record's source whether it is a placeholder, and reads the spelling
/// only where no record sources the name. A symbol `sub_cafe` at
/// `macho_stripped_main`'s `LC_MAIN` entry outranks the convention's `main`.
#[test]
fn a_stated_sub_name_outranks_the_conventions_main() {
    let mut prog = bootstrap("macho_stripped_main");
    let convention = entry_at(&prog, 0x1000005b0);
    assert_eq!(named(&convention), ("main", Some(NameSource::LcMainConvention)));
    prog.register_symbol("sub_cafe", convention.addr.clone(), NameOrigin::new(NameSource::SymbolTable));
    let entry = entry_at(&prog, 0x1000005b0);
    assert_eq!(named(&entry), ("sub_cafe", Some(NameSource::SymbolTable)));
    assert!(entry.aliases.iter().any(|alias| alias == "main"), "{:?}", entry.aliases);
}

/// A `main` that hands its arguments on, or skips one, takes its declaration
/// before the pipeline runs, not from a second run: a large one would spend
/// twice its time, and past half the per-function budget print nothing.
#[test]
fn a_main_that_hands_on_or_skips_an_argument_is_decompiled_once() {
    for (fixture, declared) in [
        ("c-arm64-hands-on-stripped", "int4 main(int4 argc,char **argv)"),
        ("c-arm64-takes-nothing-stripped", "int4 main(int4 argc,char **argv)"),
        ("c-x86_64-takes-nothing-stripped", "int4 main(int4 argc,char **argv)"),
        ("c-x86_64-argv-stripped", "int4 main(int4 argc,char **argv)"),
        ("c-x86_64-apple-stripped", "int4 main(int4 argc,char **argv,char **envp,char **apple)"),
        ("c-x86_64-stripped", "int4 main(int4 argc)"),
    ] {
        let (body, runs) = decompile_counted(bootstrap_lc_main(fixture), "main");
        assert!(body.contains(declared), "{fixture}: {body}");
        assert_eq!(runs, 1, "{fixture}");
    }
}
