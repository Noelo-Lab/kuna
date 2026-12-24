//! End-to-end gate for `WinMain` and `DllMain` named from the arguments an i386
//! MSVC startup from before `__ImageBase` passes them (P1 program prep, the
//! decoded half of `pemain`).
//!
//! `guimain_pe_i386.exe` calls
//! `exit(WinMain(GetModuleHandleA(NULL), NULL, line, show))` and
//! `guimain_dll_i386.dll` hands its arguments to the runtime's hook, its
//! initializer and `DllMain`. Their output is pinned by
//! `tests/stages/kuna-guimain.xml`; these tests take away, one at a time, each
//! fact the name rests on.

use std::path::{Path, PathBuf};

use kuna_console::engine::{bootstrap_from_object, ConsoleProgram, NameSource};
use kuna_console::ifacedecomp::{
    execute, register_decomp_commands, IfaceDecompData, DECOMPILE_MODULE,
};
use kuna_console::ifaceterm::ConsoleCommands;

use crate::common::scratch_file;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn fixture(name: &str) -> PathBuf {
    repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures").join(name)
}

fn load(bin: &Path) -> ConsoleProgram {
    let specs = repo_root().join("specs");
    let spec_roots = vec![specs.to_str().unwrap().to_string()];
    let mut prog = bootstrap_from_object(bin.to_str().unwrap(), "", &spec_roots)
        .expect("bootstrap fixture with built processor specs");
    prog.commit_pending_analysis().expect("analysis commit succeeds");
    prog
}

/// The fixture `name` after `patch`, which is also told where the PE header is.
fn load_patched(name: &str, patch: impl FnOnce(&mut [u8], usize)) -> ConsoleProgram {
    let mut bytes = std::fs::read(fixture(name)).expect("read fixture");
    let pe = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
    patch(&mut bytes, pe);
    let bin = scratch_file("guimain", "exe");
    std::fs::write(&bin, bytes).expect("write patched fixture");
    let prog = load(&bin);
    std::fs::remove_file(&bin).expect("remove patched fixture");
    prog
}

/// Overwrite the first (`last`: the last) occurrence of `from` with `to`.
fn replace(image: &mut [u8], from: &[u8], to: &[u8], last: bool) {
    assert_eq!(from.len(), to.len());
    let mut hits = image.windows(from.len()).enumerate().filter(|(_, w)| *w == from).map(|(i, _)| i);
    let at = if last { hits.last() } else { hits.next() }.expect("the bytes are in the fixture");
    image[at..at + to.len()].copy_from_slice(to);
}

const GUI: &str = "guimain_pe_i386.exe";
const DLL: &str = "guimain_dll_i386.dll";

/// `push eax; push esi; push 0; push 0; call [GetModuleHandleA]`: the show
/// state, the command line, `hPrevInstance` and the module name.
const WINMAIN_ARGS: &[u8] = &[0x50, 0x56, 0x6a, 0x00, 0x6a, 0x00];

/// The console transcript of decompiling the function at `addr`.
fn decompile_at(prog: ConsoleProgram, addr: u64) -> String {
    let cmds = vec![format!("load addr {addr:#x}"), "decompile".into(), "print C".into()];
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

fn assert_winmain(prog: &ConsoleProgram, name: &str) {
    let at = prog.lookup_symbol(name).unwrap_or_else(|| panic!("{name} is named"));
    assert_eq!(at.get_offset(), 0x401140);
}

fn assert_unnamed(prog: &ConsoleProgram) {
    for name in ["WinMain", "wWinMain", "DllMain"] {
        assert!(prog.lookup_symbol(name).is_none(), "{name} is named");
    }
}

#[test]
fn the_startup_names_winmain() {
    assert_winmain(&load(&fixture(GUI)), "WinMain");
}

/// A startup that fetches the command line in 2-byte characters calls `wWinMain`.
#[test]
fn the_wide_command_line_names_wwinmain() {
    let prog = load_patched(GUI, |b, _| replace(b, b"GetCommandLineA\0", b"GetCommandLineW\0", false));
    assert_winmain(&prog, "wWinMain");
}

/// An image that can fetch both kinds does not say which one the startup used.
#[test]
fn both_command_line_kinds_are_refused() {
    let prog = load_patched(GUI, |b, _| replace(b, b"GetVersion", b"_wcmdln\0\0\0", false));
    assert_unnamed(&prog);
}

#[test]
fn a_previous_instance_is_refused() {
    let prog = load_patched(GUI, |b, _| replace(b, WINMAIN_ARGS, &[0x50, 0x56, 0x6a, 0x01, 0x6a, 0x00], false));
    assert_unnamed(&prog);
}

/// `GetModuleHandleA` of a name is some other module.
#[test]
fn a_named_module_is_refused() {
    let prog = load_patched(GUI, |b, _| replace(b, WINMAIN_ARGS, &[0x50, 0x56, 0x6a, 0x00, 0x6a, 0x01], false));
    assert_unnamed(&prog);
}

/// `SW_SHOWDEFAULT` is the only show state a startup passes on its own.
#[test]
fn another_show_state_is_refused() {
    let prog = load_patched(GUI, |b, _| replace(b, &[0x6a, 0x0a, 0x58], &[0x6a, 0x0b, 0x58], false));
    assert_unnamed(&prog);
}

/// The result of `WinMain` is the exit status.
#[test]
fn a_result_nothing_takes_is_refused() {
    // mov [ebp-0x1c], eax; push eax -> push esi
    let prog = load_patched(GUI, |b, _| replace(b, &[0x89, 0x45, 0xe4, 0x50], &[0x89, 0x45, 0xe4, 0x56], false));
    assert_unnamed(&prog);
}

/// `WinMain` is `__stdcall` with sixteen bytes of arguments.
#[test]
fn another_stack_release_is_refused() {
    let prog = load_patched(GUI, |b, _| replace(b, &[0x5d, 0xc2, 0x10, 0x00], &[0x5d, 0xc2, 0x0c, 0x00], false));
    assert_unnamed(&prog);
}

/// A console program's startup calls `main`.
#[test]
fn a_console_program_is_not_read() {
    let prog = load_patched(GUI, |b, pe| b[pe + 0x5c] = 3);
    assert_unnamed(&prog);
}

#[test]
fn the_dll_entry_names_dllmain() {
    let prog = load(&fixture(DLL));
    let at = prog.lookup_symbol("DllMain").expect("DllMain is named");
    assert_eq!(at.get_offset(), 0x4010e0);
}

/// `DllMain` is `__stdcall` with twelve bytes of arguments.
#[test]
fn a_dll_callee_with_another_stack_release_is_refused() {
    let prog = load_patched(DLL, |b, _| {
        replace(b, &[0xb8, 0x01, 0, 0, 0, 0xc2, 0x0c, 0x00], &[0xb8, 0x01, 0, 0, 0, 0xc2, 0x08, 0x00], true)
    });
    assert_unnamed(&prog);
}

/// `crt_init` with a `lock cmpxchg`, whose p-code branches inside the
/// instruction, and then a call: past that instruction it is not a routine that
/// calls nothing, so it is not run in place (it calls itself here, which ran in
/// place without end), and `DllMain` is still found.
#[test]
fn a_routine_that_calls_past_an_internal_branch_is_not_run_in_place() {
    let prog = load_patched(DLL, |b, _| {
        let mut from = vec![0x83, 0x7c, 0x24, 0x08, 0x01, 0x75, 0x06, 0xff, 0x05, 0x00, 0x30, 0x40, 0x00];
        from.extend([0xb8, 0x01, 0, 0, 0, 0xc2, 0x0c, 0x00]);
        from.extend([0xcc; 11]);
        let mut to = vec![0x83, 0x7c, 0x24, 0x08, 0x01, 0x75, 0x0d]; // cmp [esp+8],1; jne .done
        to.extend([0x31, 0xc0]); // xor eax,eax
        to.extend([0xf0, 0x0f, 0xb1, 0x4c, 0x24, 0x04]); // lock cmpxchg [esp+4],ecx
        to.extend([0xe8, 0xec, 0xff, 0xff, 0xff]); // call crt_init
        to.extend([0xb8, 0x01, 0, 0, 0, 0xc2, 0x0c, 0x00]); // .done: mov eax,1; ret 0xc
        to.extend([0xcc; 4]);
        replace(b, &from, &to, false);
    });
    let at = prog.lookup_symbol("DllMain").expect("DllMain is named");
    assert_eq!(at.get_offset(), 0x4010e0);
}

/// A return past a `lock cmpxchg` releases nothing: `WinMain`'s returns disagree.
#[test]
fn a_stack_release_past_an_internal_branch_is_refused() {
    let prog = load_patched(GUI, |b, _| {
        // pop ebp; ret 0x10 -> jmp short to the padding after do_exit
        replace(b, &[0x5d, 0xc2, 0x10, 0x00], &[0xeb, 0xc8, 0xcc, 0xcc], false);
        let exit = [0xff, 0x74, 0x24, 0x04, 0xff, 0x15, 0x5c, 0x20, 0x40, 0x00, 0xc3];
        let mut from = exit.to_vec();
        from.extend([0xcc; 14]);
        let mut to = exit.to_vec();
        to.extend([0x5d, 0x85, 0xc0, 0x75, 0x03]); // pop ebp; test eax,eax; jnz +3
        to.extend([0xc2, 0x10, 0x00]); // ret 0x10
        to.extend([0xf0, 0x0f, 0xb1, 0x0c, 0x24, 0xc3]); // lock cmpxchg [esp],ecx; ret
        replace(b, &from, &to, false);
    });
    assert_unnamed(&prog);
}

/// Without the runtime's hook nothing says the entry point is the runtime's.
#[test]
fn a_dll_entry_without_the_hook_is_refused() {
    let prog = load_patched(DLL, |b, _| {
        replace(b, &[0xff, 0xd0], &[0x90, 0x90], false);
        replace(b, &[0xff, 0xd0], &[0x90, 0x90], false);
    });
    assert_unnamed(&prog);
}

/// The entry point returns what `DllMain` returns.
#[test]
fn a_dll_entry_that_drops_the_result_is_refused() {
    let prog = load_patched(DLL, |b, _| replace(b, &[0x89, 0x45, 0xf0], &[0x90, 0x90, 0x90], false));
    assert_unnamed(&prog);
}

/// What the user names the function is its name.
#[test]
fn a_user_name_wins() {
    let mut prog = load(&fixture(GUI));
    let at = prog.lookup_symbol("WinMain").expect("WinMain is named");
    prog.declare_function(at, Some("my_entry"), 0, NameSource::Declared).expect("declare");
    let body = decompile_at(prog, 0x401140);
    assert!(body.contains("my_entry(") && !body.contains("WinMain"), "got:\n{body}");
}
