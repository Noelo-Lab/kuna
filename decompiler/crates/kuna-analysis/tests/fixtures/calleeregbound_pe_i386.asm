; Clean-room repro for what a `kuna decompile` run decides about registers
; without decompiling too much or believing too much (#2122).
;
;   huge(EAX a)          more instructions than a decision may spend: left alone.
;   small(EAX a)         reads EAX: decided.
;   fail(code)           never returns, through a handler no code shows.
;   saves(s)             saves ESI and EDI and, past a call of fail only, reads
;                        both: takes one argument.
;   inlined()            nothing refers to it; it calls lone without EAX.
;   lone(EAX a)          decided: every call that can run sets EAX.
;
; Build: nasm -f bin -DRICH -I . -o calleeregbound_pe_i386.exe calleeregbound_pe_i386.asm
%define IMAGE_DLL 0
%include "pe32_data.inc"

section .text

entry:                                  ; 0x401000
    call calls_huge
    call calls_small
    call calls_saves
    call calls_lone
    ret

    align 16, db 0xcc
calls_huge:                             ; 0x401020
    mov eax, 7
    call huge
    inc dword [out]
    ret

    align 16, db 0xcc
calls_small:                            ; 0x401040
    mov eax, 8
    call small
    inc dword [out]
    ret

    align 16, db 0xcc
calls_saves:                            ; 0x401060
    push esi
    push edi
    mov esi, [out]
    mov edi, [out+4]
    push 3
    call saves
    mov [out+8], esi
    mov [out+12], edi
    pop edi
    pop esi
    ret

    align 16, db 0xcc
calls_lone:                             ; 0x401090
    mov eax, 9
    call lone
    inc dword [out]
    ret

    align 16, db 0xcc
small:                                  ; 0x4010b0
    imul eax, eax
    add [out], eax
    ret

    align 16, db 0xcc
fail:                                   ; 0x4010c0
    push dword [esp+4]
    call dword [handler]
    ret 4

    align 16, db 0xcc
saves:                                  ; 0x4010d0
    push esi
    push edi
    cmp dword [esp+12], 0
    je .cold
    mov esi, [esp+12]
    mov edi, [out]
    add esi, edi
    mov [out], esi
    pop edi
    pop esi
    ret 4
.cold:
    push 5
    call fail
    cmp edi, 16
    jl .last
    push esi
    call [iat_sleep]
.last:
    push 6
    call fail

    align 16, db 0xcc
inlined:                                ; 0x401110
    call lone
    dec dword [out]
    ret

    align 16, db 0xcc
lone:                                   ; 0x401120
    imul eax, eax
    sub [out], eax
    ret

    align 16, db 0xcc
huge:                                   ; 0x401130
%assign i 0
%rep 400
    xor [out+4], eax
    imul eax, eax, 3
    add eax, i
%assign i i+1
%endrep
    mov [out], eax
    ret

section .rdata
    align 4, db 0
import_dir:
    dd RVA(ilt), 0, 0, RVA(dll_name), RVA(iat)
    times 5 dd 0
import_dir_end:
iat:
iat_sleep: dd RVA(hn_sleep)
    dd 0
iat_end:
ilt: dd RVA(hn_sleep), 0
hn_sleep: dw 0
    db 'Sleep', 0
    align 2, db 0
dll_name: db 'KERNEL32.dll', 0

section .data
out: dd 0, 0, 0, 0
handler: dd 0

%include "pe32_data_end.inc"
