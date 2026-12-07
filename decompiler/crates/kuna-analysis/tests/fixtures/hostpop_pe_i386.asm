; Clean-room repro: callee pops Ghidra states over the wire (Noelo-Lab/kuna#2119, #2120).
;
; MSVC 8 /O2 shapes of two x86-32 functions whose calls pop their own stack
; arguments (`ret n`):
;   nested    0x401000  int __thiscall Engine::Nested8(int *src, void *p, int flag)
;                       pushes outer8's last three arguments, then calls inner,
;                       whose result is outer8's fifth argument
;   inner     0x401070  int __thiscall Engine::Inner(int *p)            ret 4
;   outer8    0x401080  int __thiscall Engine::Outer8(8 arguments)      ret 0x20
;   point_in  0x4010b0  int __stdcall PointInObj(unsigned id, float x, float y)
;                       reads x and y after lookup returns
;   lookup    0x401100  Obj *__thiscall Registry::Lookup(unsigned id, unsigned *last)
;                       reads only id, still ret 8
;
; Build: nasm -f bin -I . -o hostpop_pe_i386.exe hostpop_pe_i386.asm

%define IMAGE_DLL 0
%include "pe32_data.inc"

section .text

nested:                                 ; 0x401000
    sub esp, 0x10
    mov eax, [esp+0x14]                 ; src
    mov edx, [eax]
    push esi
    mov esi, ecx
    mov ecx, [eax+4]
    mov eax, [esp+0x20]                 ; flag
    mov [esp+4], edx                    ; loc[0]
    mov [esp+8], ecx                    ; loc[1]
    mov [esp+0xc], eax                  ; loc[2]
    mov dword [esp+0x10], 0             ; loc[3]
    test eax, eax
    jnz .call
    xor eax, eax
    pop esi
    add esp, 0x10
    ret 0xc
.call:
    push 0                              ; outer8 argument 8
    push 1                              ; outer8 argument 7
    push 1                              ; outer8 argument 6
    lea eax, [esp+0x10]                 ; &loc
    push eax                            ; inner's only argument
    mov ecx, esi
    call inner
    mov ecx, [esp+0x28]                 ; p
    push eax                            ; outer8 argument 5: inner's result
    push esi                            ; outer8 argument 4
    push 0xd0198                        ; outer8 argument 3
    push ecx                            ; outer8 argument 2: p
    mov ecx, [esi+0x158]
    lea edx, [esi+0x164]
    push edx                            ; outer8 argument 1
    call outer8
    pop esi
    add esp, 0x10
    ret 0xc

    align 16, db 0xcc
inner:                                  ; 0x401070
    mov eax, [esp+4]
    mov edx, [eax+4]
    add edx, [eax]
    mov eax, [ecx]
    add eax, edx
    ret 4

    align 16, db 0xcc
outer8:                                 ; 0x401080
    mov eax, [esp+8]
    add eax, [esp+4]
    add eax, [esp+0xc]
    add eax, [esp+0x10]
    add eax, [esp+0x14]
    add eax, [esp+0x18]
    add eax, [esp+0x1c]
    add eax, [esp+0x20]
    add eax, [ecx+4]
    ret 0x20

    align 16, db 0xcc
point_in:                               ; 0x4010b0
    push esi
    mov esi, [esp+8]                    ; id
    push g_last                         ; lookup argument 2, never read
    push esi                            ; lookup argument 1
    mov ecx, g_registry
    call lookup
    test eax, eax
    jz .miss
    mov ecx, eax
    fld dword [esp+0xc]                 ; x
    fcomp dword [ecx]                   ; rc.l
    fnstsw ax
    test ah, 1
    jnz .miss                           ; x < rc.l
    fld dword [esp+0x10]                ; y
    fcomp dword [ecx+4]                 ; rc.t
    fnstsw ax
    test ah, 1
    jnz .miss                           ; y < rc.t
    mov eax, 1
    pop esi
    ret 0xc
.miss:
    xor eax, eax
    pop esi
    ret 0xc

    align 16, db 0xcc
lookup:                                 ; 0x401100
    cmp dword [esp+4], 0x64
    sbb eax, eax
    and eax, g_obj
    ret 8

    align 16, db 0xcc
entry:                                  ; 0x401110
    push 0x3f800000                     ; y = 1.0f
    push 0x3f800000                     ; x = 1.0f
    push 7
    call point_in
    push 1
    push 0
    push g_obj
    mov ecx, g_engine
    call nested
    ret

section .rdata
import_dir:
import_dir_end:
iat:
iat_end:

section .data
g_registry: dd 0
g_last:     dd 0
g_obj:      times 8 dd 0
g_engine:   times 0x5a dd 0

%include "pe32_data_end.inc"
