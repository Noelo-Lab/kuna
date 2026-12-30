; Clean-room repro: the DLL entry point of an MSVC runtime from before
; __ImageBase, which names nothing and hands its three arguments to the
; runtime's hook, its initializer and DllMain:
;
;   if (reason == DLL_PROCESS_DETACH && !proc_attached) return FALSE;
;   if (reason == DLL_PROCESS_ATTACH || reason == DLL_THREAD_ATTACH) {
;       if (pRawDllMain && !pRawDllMain(h, reason, reserved)) return FALSE;
;       if (!crt_init(h, reason, reserved)) return FALSE;
;   }
;   status = DllMain(h, reason, reserved);
;   if (reason == DLL_PROCESS_ATTACH && !status) crt_init(h, DLL_PROCESS_DETACH, reserved);
;   if (reason == DLL_PROCESS_DETACH || reason == DLL_THREAD_DETACH) {
;       if (!crt_init(h, reason, reserved)) status = FALSE;
;       if (status && pRawDllMain) status = pRawDllMain(h, reason, reserved);
;   }
;   return status;
;
;   DllMainCRTStartup  0x401000  the entry point
;   crt_init           0x4010c0  __stdcall, counts attaches; ret 0xc
;   DllMain            0x4010e0  DisableThreadLibraryCalls(hinstDLL) on attach; ret 0xc
;
; Build: nasm -f bin -I . -o guimain_dll_i386.dll guimain_dll_i386.asm

%define IMAGE_DLL 1
%include "pe32_data.inc"

section .text

entry:
DllMainCRTStartup:                      ; 0x401000
    push ebp
    mov ebp, esp
    push ebx
    push esi
    push edi
    sub esp, 4                          ; status at ebp-0x10
    mov ebx, [ebp+8]
    mov esi, [ebp+0xc]
    mov edi, [ebp+0x10]
    test esi, esi
    jnz .attach_test
    cmp dword [proc_attached], 0
    jnz .call_main
    jmp .fail
.attach_test:
    cmp esi, 1
    je .init
    cmp esi, 2
    jne .call_main
.init:
    mov eax, [pRawDllMain]
    test eax, eax
    jz .crt
    push edi
    push esi
    push ebx
    call eax
    test eax, eax
    jz .fail
.crt:
    push edi
    push esi
    push ebx
    call crt_init
    test eax, eax
    jnz .call_main
.fail:
    xor eax, eax
    jmp .done
.call_main:
    push edi
    push esi
    push ebx
    call DllMain
    mov [ebp-0x10], eax
    cmp esi, 1
    jne .detach_test
    test eax, eax
    jnz .detach_test
    push edi
    push 0
    push ebx
    call crt_init
.detach_test:
    test esi, esi
    je .detach
    cmp esi, 3
    jne .status
.detach:
    push edi
    push esi
    push ebx
    call crt_init
    test eax, eax
    jnz .raw_detach
    and dword [ebp-0x10], 0
.raw_detach:
    cmp dword [ebp-0x10], 0
    je .status
    mov eax, [pRawDllMain]
    test eax, eax
    je .status
    push edi
    push esi
    push ebx
    call eax
    mov [ebp-0x10], eax
.status:
    mov eax, [ebp-0x10]
.done:
    lea esp, [ebp-0xc]
    pop edi
    pop esi
    pop ebx
    pop ebp
    ret 0xc

    align 64, db 0xcc
crt_init:                               ; 0x4010c0
    cmp dword [esp+8], 1
    jne .other
    inc dword [proc_attached]
.other:
    mov eax, 1
    ret 0xc

    align 32, db 0xcc
DllMain:                                ; 0x4010e0
    cmp dword [esp+8], 1
    jne .done
    push dword [esp+4]
    call [__imp_DisableThreadLibraryCalls]
.done:
    mov eax, 1
    ret 0xc

section .rdata
import_dir:
    dd RVA(ilt_k32), 0, 0, RVA(dll_k32), RVA(iat_k32)
    times 5 dd 0
import_dir_end:
iat:
iat_k32:
__imp_DisableThreadLibraryCalls: dd RVA(hn_disable)
    dd 0
iat_end:
ilt_k32: dd RVA(hn_disable), 0
hn_disable: dw 0
    db 'DisableThreadLibraryCalls', 0
    align 2, db 0
dll_k32: db 'kernel32.dll', 0

section .data
proc_attached:
    dd 0
pRawDllMain:
    dd 0

%include "pe32_data_end.inc"
