; Clean-room repro: the startup of a program whose MSVC runtime is linked in, so
; that no import names the accessors it calls.
;
;   entry          0x401000  calls the security-cookie routine and jumps to
;   common_main    0x401020  which fetches the environment, argv and argc through
;                            three local accessors, calls `main(argc, argv, envp)`
;                            and hands what it returns to `exit_program`.
;   user_main      0x4010b0  `return argc < 2 ? 0 : length(argv[1]);`
;
; -DGUI=1 builds `wWinMain(&__ImageBase, NULL, command line, show)` instead, with
; the command line skipped past its first word in 2-byte characters.
;
;
; -DDOEXIT=1 ends the program as older runtimes do: `exit_program` calls
; `doexit(status, 0, 0)`, which keeps the status on the stack across
; `TerminateProcess(GetCurrentProcess(), status)` and returns when asked to.
;
; Build: nasm -f bin -I . -o startupmain_pe_i386.exe startupmain_pe_i386.asm
;        nasm -f bin -I . -DGUI=1 -o startupmain_gui_pe_i386.exe startupmain_pe_i386.asm
;        nasm -f bin -I . -DDOEXIT=1 -o startupmain_doexit_pe_i386.exe startupmain_pe_i386.asm

%define IMAGE_DLL 0
%ifndef GUI
%define GUI 0
%endif
%ifndef DOEXIT
%define DOEXIT 0
%endif
%include "pe32_data.inc"

section .text

entry:                                  ; 0x401000
    call init_cookie
    jmp common_main

    align 16, db 0xcc
init_cookie:                            ; 0x401010
    call [imp_GetTickCount]
    mov [cookie], eax
    ret

    align 16, db 0xcc
common_main:                            ; 0x401020
    push ebp
    mov ebp, esp
    push esi
    push edi
%if GUI
    call show_window
    movzx eax, ax
    push eax
    call command_line
    push eax
    push 0
    push IMAGEBASE
    call user_main
%else
    call initial_environment
    mov edi, eax
    call p_argv
    mov esi, [eax]
    call p_argc
    push edi
    push esi
    push dword [eax]
    call user_main
    add esp, 12
%endif
    mov esi, eax
    call is_managed
    test al, al
    jnz .managed
    push esi
    call exit_program
    int3
.managed:
    mov eax, esi
    pop edi
    pop esi
    pop ebp
    ret

    align 16, db 0xcc
is_managed:
    xor al, al
    ret

    align 16, db 0xcc
exit_program:
%if DOEXIT
    push 0
    push 0
    push dword [esp+12]
    call doexit
    add esp, 12
    ret

    align 16, db 0xcc
doexit:
    push edi
    push 1
    pop edi
    cmp [exiting], edi
    jne .first
    push dword [esp+8]
    call [imp_GetCurrentProcess]
    push eax
    call [imp_TerminateProcess]
.first:
    cmp dword [esp+16], 0
    mov [exiting], edi
    jne .done
    push dword [esp+8]
    call [imp_ExitProcess]
.done:
    pop edi
    ret
%else
    push dword [esp+4]
    call [imp_ExitProcess]
    int3
%endif

%if GUI
    align 16, db 0xcc
show_window:
    mov eax, 10
    ret

    align 16, db 0xcc
command_line:
    mov edx, [raw_command_line]
.skip:
    movzx eax, word [edx]
    cmp ax, 0x20
    jbe .done
    add edx, 2
    jmp .skip
.done:
    mov eax, edx
    ret

    align 16, db 0xcc
user_main:
    push dword [esp+12]
    call length
    add esp, 4
    ret 16

    align 16, db 0xcc
length:                                 ; in 2-byte characters
    mov edx, [esp+4]
    xor eax, eax
.next:
    cmp word [edx+eax*2], 0
    je .end
    inc eax
    jmp .next
.end:
    ret
%else
    align 16, db 0xcc
p_argc:
    mov eax, argc
    ret

    align 16, db 0xcc
p_argv:
    mov eax, argv
    ret

    align 16, db 0xcc
initial_environment:
    mov eax, [environment]
    ret

    align 16, db 0xcc
user_main:
    push ebp
    mov ebp, esp
    xor eax, eax
    cmp dword [ebp+8], 2
    jl .out
    mov eax, [ebp+12]
    push dword [eax+4]
    call length
    add esp, 4
.out:
    pop ebp
    ret

    align 16, db 0xcc
length:
    mov edx, [esp+4]
    xor eax, eax
.next:
    cmp byte [edx+eax], 0
    je .end
    inc eax
    jmp .next
.end:
    ret
%endif

section .rdata
import_dir:
    dd RVA(ilt), 0, 0, RVA(dll_kernel32), RVA(iat)
    times 5 dd 0
import_dir_end:
iat:
imp_GetTickCount: dd RVA(hn_gettickcount)
imp_ExitProcess:  dd RVA(hn_exitprocess)
%if DOEXIT
imp_GetCurrentProcess: dd RVA(hn_getcurrentprocess)
imp_TerminateProcess:  dd RVA(hn_terminateprocess)
%endif
    dd 0
iat_end:
ilt: dd RVA(hn_gettickcount), RVA(hn_exitprocess)
%if DOEXIT
    dd RVA(hn_getcurrentprocess), RVA(hn_terminateprocess)
%endif
    dd 0
hn_gettickcount: dw 0
    db 'GetTickCount', 0
    align 2, db 0
hn_exitprocess: dw 0
    db 'ExitProcess', 0
    align 2, db 0
%if DOEXIT
hn_getcurrentprocess: dw 0
    db 'GetCurrentProcess', 0
    align 2, db 0
hn_terminateprocess: dw 0
    db 'TerminateProcess', 0
    align 2, db 0
%endif
dll_kernel32: db 'KERNEL32.dll', 0

section .data
cookie:           dd 0
argc:             dd 0
argv:             dd 0
environment:      dd 0
raw_command_line: dd 0
%if DOEXIT
exiting:          dd 0
%endif

%include "pe32_data_end.inc"
