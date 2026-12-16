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
; Build: nasm -f bin -I . -o startupmain_pe_i386.exe startupmain_pe_i386.asm
;        nasm -f bin -I . -DGUI=1 -o startupmain_gui_pe_i386.exe startupmain_pe_i386.asm

%define IMAGE_DLL 0
%ifndef GUI
%define GUI 0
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
    push dword [esp+4]
    call [imp_ExitProcess]
    int3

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
    dd 0
iat_end:
ilt: dd RVA(hn_gettickcount), RVA(hn_exitprocess), 0
hn_gettickcount: dw 0
    db 'GetTickCount', 0
    align 2, db 0
hn_exitprocess: dw 0
    db 'ExitProcess', 0
    align 2, db 0
dll_kernel32: db 'KERNEL32.dll', 0

section .data
cookie:           dd 0
argc:             dd 0
argv:             dd 0
environment:      dd 0
raw_command_line: dd 0

%include "pe32_data_end.inc"
