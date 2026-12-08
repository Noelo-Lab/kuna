; Clean-room repro for calleereginputs `custom`: a callee that reads ESI and
; hands its incoming EDX on only as a stack argument of an import call (the
; shape of a VC6 registry helper).
;
;   openkey(ESI obj, EDX name)  reserves a slot with `push ecx`, then pushes
;                               the slot's address, the incoming EDX and the
;                               handle at [esi] for RegOpenKeyA (stdcall, 3
;                               arguments, no built-in prototype), stores the
;                               result at [esi+4] and returns the slot. Both
;                               call sites set ESI and EDX. The opening-line
;                               walk takes `push edx` for a save, so the
;                               callee must not get an ESI-only model.

; Build: nasm -f bin -I . -o calleeregpushedx_pe_i386.exe calleeregpushedx_pe_i386.asm
%define IMAGE_DLL 0
%include "pe32_data.inc"

section .text

openkey:                                ; 0x401000
    push ecx
    lea eax, [esp]
    push eax
    push edx
    push dword [esi]
    call [__imp_RegOpenKeyA]
    mov [esi+4], eax
    mov eax, [esp]
    pop ecx
    ret

    align 16, db 0xcc
entry:                                  ; 0x401020
    mov esi, obj1
    mov edx, name1
    call openkey
    mov esi, obj2
    mov edx, name2
    call openkey
    ret

section .rdata
    align 4, db 0
import_dir:
    dd RVA(ilt_adv), 0, 0, RVA(dll_adv), RVA(iat_adv)
    times 5 dd 0
import_dir_end:
iat:
iat_adv:
__imp_RegOpenKeyA: dd RVA(hn_regopenkeya)
    dd 0
iat_end:
ilt_adv: dd RVA(hn_regopenkeya), 0
hn_regopenkeya: dw 0
    db 'RegOpenKeyA', 0
    align 2, db 0
dll_adv: db 'advapi32.dll', 0
name1: db 'Software\kuna', 0
name2: db 'Software\kuna\opts', 0

section .data
obj1: dd 0x80000001, 0
obj2: dd 0x80000002, 0

%include "pe32_data_end.inc"
