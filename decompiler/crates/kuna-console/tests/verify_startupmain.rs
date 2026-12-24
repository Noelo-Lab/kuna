//! The user entry function of an image whose C runtime is linked in, where no
//! import or symbol names the runtime: `pemain` and `elfmain` read it out of the
//! arguments the startup code passes.
//!
//! Each fixture is one startup in assembly (`startupmain_pe_i386.asm`,
//! `startupmain_pe_x86_64.asm`, `startupmain.S`; see the fixtures README). The
//! refusals patch one instruction or header field of the same image, so each
//! shows that one piece of the evidence is needed.

use std::path::PathBuf;

use kuna_console::engine::bootstrap_from_object;

use crate::common;

const PROGRAM_NAMES: [&str; 4] = ["main", "wmain", "WinMain", "wWinMain"];

/// `(address, name)` of the user entry function kuna names in `fixture` after
/// each of `patches`, found by the bytes it replaces, has been applied.
fn user_entry(fixture: &str, patches: &[(&[u8], &[u8])]) -> Option<(u64, &'static str)> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap();
    let mut bytes = std::fs::read(root.join("decompiler/crates/kuna-analysis/tests/fixtures").join(fixture))
        .unwrap_or_else(|e| panic!("{fixture}: {e}"));
    for (old, new) in patches {
        let mut found = (0..bytes.len() - old.len()).filter(|&at| bytes[at..].starts_with(old));
        let at = found.next().unwrap_or_else(|| panic!("{fixture}: {old:x?} is not there"));
        assert_eq!(found.next(), None, "{fixture}: {old:x?} is there twice");
        bytes[at..at + new.len()].copy_from_slice(new);
    }
    let path = common::scratch_file("startupmain", "bin");
    std::fs::write(&path, &bytes).unwrap();
    let specs = vec![root.join("specs").to_str().unwrap().to_string()];
    let mut prog = bootstrap_from_object(path.to_str().unwrap(), "", &specs)
        .expect("bootstrap fixture with built processor specs");
    prog.commit_pending_analysis().expect("analysis commit succeeds");
    std::fs::remove_file(&path).ok();
    PROGRAM_NAMES.into_iter().find_map(|name| Some((prog.lookup_symbol(name)?.get_offset(), name)))
}

/// MSVC with a static UCRT: `main(*__p___argc(), *__p___argv(), environment())`.
#[test]
fn reads_main_past_accessors_that_are_linked_in() {
    assert_eq!(user_entry("startupmain_pe_i386.exe", &[]), Some((0x4010b0, "main")));
}

/// MinGW with a UCRT: `*__p___initenv() = envp; main(argc, argv, envp)`.
#[test]
fn reads_main_by_the_globals_it_is_passed() {
    assert_eq!(user_entry("startupmain_pe_x86_64.exe", &[]), Some((0x140001090, "main")));
}

/// A GUI program: `wWinMain(&__ImageBase, NULL, command_line(), show)`, or `WinMain`
/// when the command line is read in bytes (`movzx eax, byte [edx]`).
#[test]
fn reads_winmain_and_the_width_of_its_command_line() {
    let gui = "startupmain_gui_pe_i386.exe";
    assert_eq!(user_entry(gui, &[]), Some((0x4010b0, "wWinMain")));
    let bytes: (&[u8], &[u8]) = (&[0x0f, 0xb7, 0x02], &[0x0f, 0xb6, 0x02]);
    assert_eq!(user_entry(gui, &[bytes]), Some((0x4010b0, "WinMain")));
}

/// `_start` of a stripped static image: glibc's, musl's, and glibc's for
/// position-independent i386 code.
#[test]
fn reads_the_main_an_elf_start_passes_on() {
    assert_eq!(user_entry("startupmain_x86_64", &[]), Some((0x400100, "main")));
    assert_eq!(user_entry("startupmain_musl_x86_64", &[]), Some((0x400100, "main")));
    assert_eq!(user_entry("startupmain_i386", &[]), Some((0x80480f0, "main")));
}

/// A DLL and a driver start at code of their own and have no `main`.
#[test]
fn a_dll_or_a_driver_has_no_main() {
    let program = "startupmain_pe_i386.exe";
    // SizeOfOptionalHeader, Characteristics, Magic.
    let dll: (&[u8], &[u8]) = (&[0xe0, 0, 0x02, 0x01, 0x0b, 0x01], &[0xe0, 0, 0x02, 0x21, 0x0b, 0x01]);
    assert_eq!(user_entry(program, &[dll]), None, "IMAGE_FILE_DLL");
    // SizeOfHeaders, CheckSum, Subsystem.
    let native: (&[u8], &[u8]) = (&[0, 2, 0, 0, 0, 0, 0, 0, 2, 0], &[0, 2, 0, 0, 0, 0, 0, 0, 1, 0]);
    assert_eq!(user_entry(program, &[native]), None, "IMAGE_SUBSYSTEM_NATIVE");
}

/// What the callee returns has to become the exit status.
#[test]
fn a_callee_whose_result_is_not_the_exit_status_is_not_main() {
    // jne .managed; push esi  ->  jne .managed; push edi
    let exit: (&[u8], &[u8]) = (&[0x75, 0x07, 0x56], &[0x75, 0x07, 0x57]);
    assert_eq!(user_entry("startupmain_pe_i386.exe", &[exit]), None, "exit_program(environment)");
    // mov ebx,eax; cmp [managed],0  ->  xor eax,eax; cmp [managed],0
    let exit: (&[u8], &[u8]) = (&[0x89, 0xc3, 0x83, 0x3d], &[0x31, 0xc0, 0x83, 0x3d]);
    assert_eq!(user_entry("startupmain_pe_x86_64.exe", &[exit]), None, "exit_program(0)");
}

/// The import the result is handed to is `exit` or `ExitProcess`, not one that goes
/// on, and the program does not exit with another routine's result.
#[test]
fn a_callee_whose_result_the_program_goes_on_from_is_not_main() {
    let program = "startupmain_pe_i386.exe";
    // push esi; call exit_program; int3  ->  push esi; call [import]
    let exit_program: &[u8] = &[0x56, 0xe8, 0x1b, 0, 0, 0, 0xcc];
    let exit_process: (&[u8], &[u8]) = (exit_program, &[0x56, 0xff, 0x15, 0x2c, 0x20, 0x40, 0]);
    assert_eq!(user_entry(program, &[exit_process]), Some((0x4010b0, "main")), "ExitProcess(main())");
    let tick_count: (&[u8], &[u8]) = (exit_program, &[0x56, 0xff, 0x15, 0x28, 0x20, 0x40, 0]);
    assert_eq!(user_entry(program, &[tick_count]), None, "GetTickCount(result)");
    // if (!is_managed()) exit_program(result);  ->  ExitProcess(is_managed(result));
    let another: (&[u8], &[u8]) = (
        &[0xe8, 0x15, 0, 0, 0, 0x84, 0xc0, 0x75, 0x07, 0x56, 0xe8, 0x1b, 0, 0, 0, 0xcc],
        &[0x56, 0xe8, 0x14, 0, 0, 0, 0x50, 0xff, 0x15, 0x2c, 0x20, 0x40, 0, 0xcc, 0xcc, 0xcc],
    );
    assert_eq!(user_entry(program, &[another]), None, "ExitProcess(is_managed(result))");
}

/// An i386 `WinMain` is `__stdcall` and releases its four arguments.
#[test]
fn a_callee_that_releases_other_arguments_is_not_winmain() {
    let release: (&[u8], &[u8]) = (&[0xc2, 0x10, 0], &[0xc2, 0x0c, 0]);
    assert_eq!(user_entry("startupmain_gui_pe_i386.exe", &[release]), None, "ret 0xc");
}

/// Three values that are not the runtime's argc, argv and envp.
#[test]
fn other_arguments_are_not_mains() {
    // push edi; push esi; push dword [eax]  ->  push edi; push esi; push eax; nop
    let argc: (&[u8], &[u8]) = (&[0x57, 0x56, 0xff, 0x30], &[0x57, 0x56, 0x50, 0x90]);
    assert_eq!(user_entry("startupmain_pe_i386.exe", &[argc]), None, "&__argc");
    // mov [rax],r8  ->  nothing
    let initenv: (&[u8], &[u8]) = (&[0x4c, 0x89, 0x00], &[0x90, 0x90, 0x90]);
    assert_eq!(user_entry("startupmain_pe_x86_64.exe", &[initenv]), None, "envp stays where it is");
    // push eax; push 0; push __ImageBase  ->  push eax; push 1; push __ImageBase
    let previous: (&[u8], &[u8]) = (&[0x50, 0x6a, 0x00, 0x68], &[0x50, 0x6a, 0x01, 0x68]);
    assert_eq!(user_entry("startupmain_gui_pe_i386.exe", &[previous]), None, "hPrevInstance");
    // mov rdx,rsp  ->  mov rdx,rax
    let argv: (&[u8], &[u8]) = (&[0x48, 0x89, 0xe2], &[0x48, 0x89, 0xc2]);
    assert_eq!(user_entry("startupmain_x86_64", &[argv]), None, "not the initial stack");
}
