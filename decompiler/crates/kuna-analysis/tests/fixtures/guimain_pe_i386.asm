; Clean-room repro: the GUI startup of an MSVC runtime from before __ImageBase,
; which names nothing and calls
;
;   exit(WinMain(GetModuleHandleA(NULL), NULL, command_line,
;                si.dwFlags & STARTF_USESHOWWINDOW ? si.wShowWindow : SW_SHOWDEFAULT))
;
; Its frame comes from a `_SEH_prolog`-style helper that sets the caller's ebp
; and moves its esp, and `Sleep` on one path only leaves the stack pointer
; counted from a different call on each side of the merge after it.
; `init_app(GetModuleHandleA(NULL), 0)` takes the same first two arguments as
; WinMain, but no show state.
;
;   WinMainCRTStartup  0x401000  the entry point
;   seh_prolog         0x4010a0  frame helper, 0x60 bytes of locals
;   init_app           0x401100  LoadIconA(hInstance, IDI_APPLICATION)
;   do_exit            0x401120  ExitProcess(status)
;   WinMain            0x401140  LoadIconA(hInstance, ...), then
;                                MessageBoxA(NULL, lpCmdLine, NULL, nShowCmd); ret 0x10
;
; Build: nasm -f bin -I . -o guimain_pe_i386.exe guimain_pe_i386.asm

%define IMAGE_DLL 0
%include "pe32_data.inc"

section .text

entry:
WinMainCRTStartup:                      ; 0x401000
    push 0x60
    push scope_table
    call seh_prolog                     ; ebp = entry esp - 4
    call [__imp_GetVersion]
    mov [os_version], eax
    test eax, eax
    jnz .known
    push 1
    call [__imp_Sleep]
.known:
    call [__imp_GetCommandLineA]
    mov esi, eax
.skip:                                  ; past the program name
    mov al, [esi]
    cmp al, ' '
    jbe .args
    inc esi
    jmp .skip
.args:
    mov dword [ebp-0x40], 0             ; si.dwFlags (si at ebp-0x6c)
    lea eax, [ebp-0x6c]
    push eax
    call [__imp_GetStartupInfoA]
    push 0
    call [__imp_GetModuleHandleA]
    push 0
    push eax
    call init_app
    add esp, 8
    test byte [ebp-0x40], 1
    jz .default
    movzx eax, word [ebp-0x3c]          ; si.wShowWindow
    jmp .show
.default:
    push 10                             ; SW_SHOWDEFAULT
    pop eax
.show:
    push eax
    push esi
    push 0
    push 0
    call [__imp_GetModuleHandleA]
    push eax
    call WinMain
    mov [ebp-0x1c], eax
    push eax
    call do_exit
    int3

    align 32, db 0xcc
seh_prolog:                             ; 0x4010a0
    push except_handler
    mov eax, [fs:0]
    push eax
    mov eax, [esp+0x10]                 ; the size of the caller's locals
    mov [esp+0x10], ebp
    lea ebp, [esp+0x10]
    sub esp, eax
    push ebx
    push esi
    push edi
    mov eax, [ebp-8]                    ; this call's return address
    mov [ebp-0x18], esp
    push eax
    mov eax, [ebp-4]
    mov dword [ebp-4], -1
    mov [ebp-8], eax
    lea eax, [ebp-0x10]
    mov [fs:0], eax
    ret

    align 16, db 0xcc
except_handler:
    xor eax, eax
    ret

    align 32, db 0xcc
init_app:                               ; 0x401100
    push 0x7f00
    push dword [esp+8]
    call [__imp_LoadIconA]
    ret

    align 32, db 0xcc
do_exit:                                ; 0x401120
    push dword [esp+4]
    call [__imp_ExitProcess]
    ret

    align 32, db 0xcc
WinMain:                                ; 0x401140
    push ebp
    mov ebp, esp
    push 0x7f00
    push dword [ebp+8]                  ; hInstance
    call [__imp_LoadIconA]
    push dword [ebp+0x14]               ; nShowCmd
    push 0
    push dword [ebp+0x10]               ; lpCmdLine
    push 0
    call [__imp_MessageBoxA]
    pop ebp
    ret 0x10

section .rdata
scope_table:
    dd -1, 0, 0
import_dir:
    dd RVA(ilt_k32), 0, 0, RVA(dll_k32), RVA(iat_k32)
    dd RVA(ilt_u32), 0, 0, RVA(dll_u32), RVA(iat_u32)
    times 5 dd 0
import_dir_end:
iat:
iat_k32:
__imp_GetVersion: dd RVA(hn_getversion)
__imp_Sleep: dd RVA(hn_sleep)
__imp_GetCommandLineA: dd RVA(hn_getcommandline)
__imp_GetStartupInfoA: dd RVA(hn_getstartupinfo)
__imp_GetModuleHandleA: dd RVA(hn_getmodulehandle)
__imp_ExitProcess: dd RVA(hn_exitprocess)
    dd 0
iat_u32:
__imp_LoadIconA: dd RVA(hn_loadicon)
__imp_MessageBoxA: dd RVA(hn_messagebox)
    dd 0
iat_end:
ilt_k32:
    dd RVA(hn_getversion), RVA(hn_sleep), RVA(hn_getcommandline), RVA(hn_getstartupinfo)
    dd RVA(hn_getmodulehandle), RVA(hn_exitprocess), 0
ilt_u32:
    dd RVA(hn_loadicon), RVA(hn_messagebox), 0
hn_getversion: dw 0
    db 'GetVersion', 0
    align 2, db 0
hn_sleep: dw 0
    db 'Sleep', 0
    align 2, db 0
hn_getcommandline: dw 0
    db 'GetCommandLineA', 0
    align 2, db 0
hn_getstartupinfo: dw 0
    db 'GetStartupInfoA', 0
    align 2, db 0
hn_getmodulehandle: dw 0
    db 'GetModuleHandleA', 0
    align 2, db 0
hn_exitprocess: dw 0
    db 'ExitProcess', 0
    align 2, db 0
hn_loadicon: dw 0
    db 'LoadIconA', 0
    align 2, db 0
hn_messagebox: dw 0
    db 'MessageBoxA', 0
    align 2, db 0
dll_k32: db 'kernel32.dll', 0
dll_u32: db 'user32.dll', 0

section .data
os_version:
    dd 0

%include "pe32_data_end.inc"
