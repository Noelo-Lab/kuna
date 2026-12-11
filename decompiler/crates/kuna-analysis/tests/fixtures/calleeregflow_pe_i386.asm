; Clean-room repro for calleereginputs `custom`: where the caller's write of a
; callee-saved register argument (EBX/ESI/EDI) may sit (#2122).
;
;   esiptr(ESI p)    reads [esi], [esi+4]. Three call sites, each a shape MSVC /O2
;                    emits: ESI set, then a call to `helper` (which keeps ESI),
;                    then the call; ESI advanced as a loop pointer (set before the
;                    loop, rewritten after each call); ESI set in the call's own
;                    block. Every path writes ESI -> ESI is its argument.
;   helper(n)        a plain __stdcall callee that never touches ESI.
;   esinear(ESI p)   reads [esi+8]; its one site sets ESI in its block.
;   esiafter(ESI p)  reads [esi+12]; its one site sets ESI before a call to
;                    esinear, which itself reads ESI and so is not taken to keep
;                    it -> not decided.
;   ediskip(EDI p)   reads [edi]; its one site's EDI write sits on one arm of a
;                    branch -> the other path reaches the call unset -> not decided.
;   ebxloop(EBX p)   reads [ebx]; its one site is a loop whose back edge crosses
;                    the call to ebxloop itself and never rewrites EBX -> not
;                    decided.

; Build: nasm -f bin -I . -o calleeregflow_pe_i386.exe calleeregflow_pe_i386.asm
%define IMAGE_DLL 0
%include "pe32_data.inc"

section .text

esiptr:                                 ; 0x401000
    mov eax, [esi]
    add eax, [esi+4]
    ret

    align 16, db 0xcc
helper:                                 ; 0x401010
    mov eax, [esp+4]
    add eax, 1
    ret 4

    align 16, db 0xcc
esinear:                                ; 0x401020
    mov eax, [esi+8]
    ret

    align 16, db 0xcc
esiafter:                               ; 0x401030
    mov eax, [esi+12]
    ret

    align 16, db 0xcc
ediskip:                                ; 0x401040
    mov eax, [edi]
    ret

    align 16, db 0xcc
ebxloop:                                ; 0x401050
    mov eax, [ebx]
    ret

    align 16, db 0xcc
entry:                                  ; 0x401060
    push ebx
    push esi
    push edi
    ; esiptr site 1: ESI set, then a call that keeps ESI, then the call
    mov esi, buf
    push 5
    call helper
    call esiptr
    mov [out], eax
    ; esiptr site 2: ESI walks the buffer in a loop
    mov esi, buf
    mov ebx, 2
.walk:
    call esiptr
    add [out], eax
    add esi, 4
    dec ebx
    jnz .walk
    ; esiptr site 3: ESI set in the call's own block
    mov esi, buf+8
    call esiptr
    add [out], eax
    ; esinear: ESI set in its block; esiafter: ESI set before esinear's call
    mov esi, buf
    call esinear
    call esiafter
    add [out], eax
    ; ediskip: EDI set on one arm only
    mov eax, [out]
    test eax, eax
    jz .skip
    mov edi, buf
.skip:
    call ediskip
    add [out], eax
    ; ebxloop: EBX set once, the back edge crosses ebxloop's own call
    mov ebx, buf
    mov dword [cnt], 3
.again:
    call ebxloop
    add [out], eax
    dec dword [cnt]
    jnz .again
    mov eax, [out]
    pop edi
    pop esi
    pop ebx
    ret

section .rdata
    align 4, db 0
import_dir:
    dd RVA(ilt_foo), 0, 0, RVA(dll_foo), RVA(iat_foo)
    times 5 dd 0
import_dir_end:
iat:
iat_foo:
__imp_FooBar: dd RVA(hn_foobar)
    dd 0
iat_end:
ilt_foo: dd RVA(hn_foobar), 0
hn_foobar: dw 0
    db 'FooBar', 0
    align 2, db 0
dll_foo: db 'foo.dll', 0

section .data
buf: dd 1, 2, 3, 4, 5, 6, 7, 8
out: dd 0
cnt: dd 0

%include "pe32_data_end.inc"
