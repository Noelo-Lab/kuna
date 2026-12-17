//! End-to-end gate for the declarations of a PE program's entry functions: a
//! function the image names `main`, `wmain`, `WinMain` or `DllMain` takes the
//! declaration the C runtime or Windows calls it with (P1 program prep).
//!
//! `crtmain_x86_64.exe` is the reduced form of the startup
//! crackmes.one/65acadf3eef082e477ff5ede presents (`crtmain_x86_64.py` carries the
//! byte-by-byte layout): it fetches the three arguments through the named UCRT
//! accessors and calls `main`, which ignores them, so reading `main`'s body alone
//! finds no parameter. `userentry_pe_x86_64.exe` and `userentry_pe_i386.exe` name
//! their entry functions in the COFF symbol table. The output shapes are pinned by
//! `tests/stages/kuna-entrymainproto.xml`; these tests cover where the declaration
//! must NOT be applied.

use std::path::{Path, PathBuf};

use kuna_console::engine::{bootstrap_from_object, ConsoleProgram};
use kuna_console::ifacedecomp::{
    execute, register_decomp_commands, IfaceDecompData, DECOMPILE_MODULE,
};
use kuna_console::ifaceterm::ConsoleCommands;

use crate::common::scratch_file;

/// The entry function the CRT startup calls, under the name the fixture mints
/// for it before `pemain` renames it.
const MAIN: &str = "sub_140001000";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn fixture(name: &str) -> PathBuf {
    repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures").join(name)
}

fn bootstrap(fast_funcdisc: bool) -> ConsoleProgram {
    load(&fixture("crtmain_x86_64.exe"), fast_funcdisc)
}

fn load(bin: &Path, fast_funcdisc: bool) -> ConsoleProgram {
    let specs = repo_root().join("specs");
    let spec_roots = vec![specs.to_str().unwrap().to_string()];
    let mut prog = bootstrap_from_object(bin.to_str().unwrap(), "", &spec_roots)
        .expect("bootstrap fixture with built processor specs");
    prog.arch_mut()
        .set_kuna_option("fast_funcdisc", if fast_funcdisc { "on" } else { "off" })
        .expect("fast_funcdisc flips");
    prog.commit_pending_analysis().expect("analysis commit succeeds");
    prog
}

/// The fixture `name` after `patch`, which is also told where the PE header is.
fn load_patched(name: &str, patch: impl FnOnce(&mut [u8], usize)) -> ConsoleProgram {
    let mut bytes = std::fs::read(fixture(name)).expect("read fixture");
    let pe = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
    patch(&mut bytes, pe);
    let bin = scratch_file("userentry", "exe");
    std::fs::write(&bin, bytes).expect("write patched fixture");
    let prog = load(&bin, true);
    std::fs::remove_file(&bin).expect("remove patched fixture");
    prog
}

/// Give the COFF symbol named `from`, padded to eight bytes or in the string
/// table, the name `to`.
fn rename<const N: usize>(image: &mut [u8], from: &[u8; N], to: &[u8; N]) {
    let at = image.windows(N).rposition(|w| w == from).expect("the symbol");
    image[at..at + N].copy_from_slice(to);
}

fn decompile(prog: ConsoleProgram, name: &str) -> String {
    decompile_with(prog, name, &[])
}

/// The console transcript of decompiling `name` after running `setup`.
fn decompile_with(prog: ConsoleProgram, name: &str, setup: &[&str]) -> String {
    let cmds: Vec<String> = setup
        .iter()
        .map(|c| c.to_string())
        .chain([format!("load function {name}"), "decompile".into(), "print C".into()])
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
    status.optr.clone()
}

/// `main` as the C runtime calls it, in the console's spelling.
const MAIN_DECL: &str = "main(int4 argc,char **argv,char **envp)";

#[test]
fn a_main_the_startup_names_takes_the_declaration() {
    let prog = bootstrap(true);
    assert!(prog.lookup_symbol(MAIN).is_none(), "pemain renames the callee");
    let body = decompile(prog, "main");
    assert!(body.contains(MAIN_DECL), "got:\n{body}");
}

/// With only the always-on oracles running, nothing but `pemain` finds this
/// fixture's `main`, and the declaration still needs a function to land on.
#[test]
fn the_declaration_lands_with_no_recursive_discovery() {
    let body = decompile(bootstrap(false), "main");
    assert!(body.contains(MAIN_DECL), "got:\n{body}");
}

/// `AddressOfEntryPoint` at `main` is a program linked without the runtime: the
/// loader calls it, with no `argc`.
#[test]
fn the_function_the_loader_calls_is_not_declared() {
    let prog = load_patched("userentry_pe_x86_64.exe", |b, pe| {
        b[pe + 0x28..pe + 0x2c].copy_from_slice(&0x1070u32.to_le_bytes());
    });
    let body = decompile(prog, "main");
    assert!(body.contains("main(void)"), "got:\n{body}");
}

/// A DLL that exports or keeps a `main` is not called by a runtime.
#[test]
fn a_library_does_not_take_a_program_declaration() {
    let prog = load_patched("userentry_pe_x86_64.exe", |b, pe| b[pe + 0x17] |= 0x20);
    let body = decompile(prog, "main");
    assert!(body.contains("main(void)"), "got:\n{body}");
}

/// The one entry Windows documents for a library.
#[test]
fn a_library_declares_its_dllmain() {
    let prog = load_patched("userentry_pe_x86_64.exe", |b, pe| {
        b[pe + 0x17] |= 0x20;
        rename(b, b"WinMain\0", b"DllMain\0");
    });
    let body = decompile(prog, "DllMain");
    let decl = "BOOL DllMain(HINSTANCE hinstDLL,DWORD fdwReason,void *lpvReserved)";
    assert!(body.contains(decl), "got:\n{body}");
}

/// A driver's subsystem has no C runtime startup.
#[test]
fn a_native_image_does_not_take_the_declaration() {
    let prog = load_patched("userentry_pe_x86_64.exe", |b, pe| b[pe + 0x5c] = 1);
    let body = decompile(prog, "main");
    assert!(body.contains("main(void)"), "got:\n{body}");
}

/// Two functions called `main` leave no telling which one the runtime calls.
#[test]
fn a_name_two_functions_carry_is_not_declared() {
    let prog = load_patched("userentry_pe_x86_64.exe", |b, _| {
        rename(b, b"wmain\0\0\0", b"main\0\0\0\0");
    });
    let body = decompile(prog, "sub_140001070");
    assert!(!body.contains("argv"), "got:\n{body}");
}

/// Free Pascal gives the program body two names, and its runtime calls it with no
/// argument.
#[test]
fn a_pascal_program_body_is_not_declared() {
    let prog = load_patched("userentry_pe_x86_64.exe", |b, _| {
        rename(b, b"___tls_end__", b"PASCALMAIN\0\0");
    });
    let body = decompile(prog, "main");
    assert!(body.contains("main(void)"), "got:\n{body}");
}

/// A declaration the user gives replaces the platform's.
#[test]
fn a_user_declaration_replaces_it() {
    let prog = load(&fixture("userentry_pe_x86_64.exe"), true);
    let body = decompile_with(prog, "main", &["parse line extern int4 main(int8 key);"]);
    assert!(body.contains("main(int8 key)"), "got:\n{body}");
}

/// A prototype another source parks is evidence about the body's calls; only the
/// platform's own declaration is not.
#[test]
fn another_prototype_is_not_marked_as_the_platforms() {
    let mut prog = load(&fixture("userentry_pe_x86_64.exe"), true);
    let main = prog.lookup_symbol("main").expect("the fixture names main");
    assert!(prog.arch().is_stated_entry(&main));
    let pieces = prog.arch().symboltab.function_proto_pieces_across_scopes(&main).expect("declared").clone();
    prog.arch_mut().set_function_prototype_pieces_at(&main, pieces);
    assert!(!prog.arch().is_stated_entry(&main));
}
