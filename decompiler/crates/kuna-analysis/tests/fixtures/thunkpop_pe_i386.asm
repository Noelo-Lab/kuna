; Clean-room repro: the pop of a call through an import thunk
; (Noelo-Lab/kuna#2119).
;
; MSVC /O2 shape of a DLL export that calls a static helper which pops more
; than it reads, under a critical section, and on its error path an import
; through the thunk MSVC emits for an import called without
; __declspec(dllimport):
;   point_in   0x401000  int __stdcall PointInObj(unsigned id, float x, float y)
;                        reads x and y after lookup returns
;   lookup     0x4010a0  Obj *__stdcall Lookup(unsigned id, unsigned *last)
;                        reads only id, still ret 8
;   set_error  0x4010c0  jmp [__imp_SetLastError]
;
; Build: nasm -f bin -I . -o thunkpop_pe_i386.exe thunkpop_pe_i386.asm

%define IMAGE_DLL 0
%include "pe32_data.inc"

section .text

point_in:                               ; 0x401000
    push esi
    mov esi, [esp+8]                    ; id
    test esi, esi
    je .bad
    push g_lock
    call [__imp_EnterCriticalSection]
    push g_last                         ; lookup argument 2, never read
    push esi                            ; lookup argument 1
    call lookup
    test eax, eax
    je .none
    mov ecx, [eax+0x1c]                 ; obj->count
    xor esi, esi
    test ecx, ecx
    je .done
    movss xmm0, [esp+0x10]              ; y
    movss xmm1, [esp+0xc]               ; x
    mov eax, [eax+0x20]                 ; obj->rects
    jmp .test
.next:
    add eax, 0x1c
    dec ecx
    je .done
.test:
    test byte [eax+0x1a], 1             ; hidden
    jne .next
    ucomiss xmm1, [eax]                 ; x < l
    jb .next
    ucomiss xmm0, [eax+4]               ; y < t
    jb .next
    movss xmm2, [eax+8]
    ucomiss xmm2, xmm1                  ; r <= x
    jbe .next
    movss xmm2, [eax+0xc]
    ucomiss xmm2, xmm0                  ; b <= y
    jbe .next
    mov esi, 1
.done:
    push g_lock
    call [__imp_LeaveCriticalSection]
    mov eax, esi
    pop esi
    ret 0xc
.bad:
    push 0x57                           ; ERROR_INVALID_PARAMETER
    call set_error
    xor esi, esi
    mov eax, esi
    pop esi
    ret 0xc
.none:
    push g_lock
    call [__imp_LeaveCriticalSection]
    xor esi, esi
    mov eax, esi
    pop esi
    ret 0xc

    align 16, db 0xcc
lookup:                                 ; 0x4010a0
    xor ecx, ecx
    cmp dword [esp+4], 0x64
    mov eax, g_obj
    cmovae eax, ecx
    ret 8

    align 16, db 0xcc
set_error:                              ; 0x4010c0
    jmp [__imp_SetLastError]

    align 16, db 0xcc
entry:                                  ; 0x4010d0
    push 0x3f800000                     ; y = 1.0f
    push 0x3f800000                     ; x = 1.0f
    push 7
    call point_in
    ret

section .rdata
    align 4, db 0
import_dir:
    dd RVA(ilt_kernel32), 0, 0, RVA(dll_kernel32), RVA(iat_kernel32)
    times 5 dd 0
import_dir_end:
iat:
iat_kernel32:
__imp_EnterCriticalSection: dd RVA(hn_enter)
__imp_LeaveCriticalSection: dd RVA(hn_leave)
__imp_SetLastError:         dd RVA(hn_setlasterror)
    dd 0
iat_end:
ilt_kernel32: dd RVA(hn_enter), RVA(hn_leave), RVA(hn_setlasterror), 0
hn_enter: dw 0
    db 'EnterCriticalSection', 0
    align 2, db 0
hn_leave: dw 0
    db 'LeaveCriticalSection', 0
    align 2, db 0
hn_setlasterror: dw 0
    db 'SetLastError', 0
    align 2, db 0
dll_kernel32: db 'KERNEL32.dll', 0

section .data
g_lock:     times 6 dd 0
g_last:     dd 0
g_obj:      times 9 dd 0

%include "pe32_data_end.inc"
