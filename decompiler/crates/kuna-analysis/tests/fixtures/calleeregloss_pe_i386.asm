; Clean-room repro for `calleereginputs` decisions that would cost a call or a
; prototype an argument (#2122).
;
;   take(a)            `ret 4`, adds its stack argument to a global.
;   ediarg(EDI p, b)   reads [edi] only past a branch; every site sets EDI.
;   plain(EDI p, b)    the same shape, called from `fine` alone.
;   guessed()          keeps `buf` in [esp+4], pushes the string "tag" for the
;                      first of two `take` calls, reloads [esp+4] into ESI and
;                      loads EDI from [esi+8] for `ediarg`. The call through a
;                      global in between states no pop, so the stack solver
;                      guesses that `take` pops nothing and places the reload two
;                      pushes too low, on the slot "tag" was pushed to. Giving
;                      `ediarg` its EDI would read "tag" there, and the first
;                      `take` would lose it.
;   fine()             calls `plain` with EDI set by a `mov`.
;   probed(ECX p, EDX b)
;                      reserves its frame through `probe` before it reads either
;                      register. Its finished body keeps EDX across that call and
;                      loses ECX, so its own reads state EDX alone.
;   relayed(ECX p, EDX b)
;                      the same, but hands ECX on untouched to `reader`.
;   probe(EAX n)       takes n bytes off its caller's stack and keeps ECX and EDX.
;
; Build: nasm -f bin -DRICH -I . -o calleeregloss_pe_i386.exe calleeregloss_pe_i386.asm
%define IMAGE_DLL 0
%include "pe32_data.inc"

section .text

entry:                                  ; 0x401000
    call guessed
    call fine
    mov ecx, buf
    mov edx, 6
    call probed
    mov [out], eax
    ret

    align 16, db 0xcc
take:                                   ; 0x401020
    mov eax, [esp+4]
    add [out], eax
    ret 4

    align 16, db 0xcc
ediarg:                                 ; 0x401030
    mov eax, [esp+4]
    test eax, eax
    jz .z
    add eax, [edi]
.z:
    ret 4

    align 16, db 0xcc
plain:                                  ; 0x401040
    mov eax, [esp+4]
    test eax, eax
    jz .z
    sub eax, [edi]
.z:
    ret 4

    align 16, db 0xcc
guessed:                                ; 0x401050
    push ebp
    mov ebp, esp
    push esi
    push edi
    sub esp, 8
    mov dword [esp+4], buf
    push tag
    call take
    push 7
    call take
    call [hook]
    mov esi, [esp+4]
    mov edi, [esi+8]
    push 3
    call ediarg
    mov [out], eax
    lea esp, [ebp-8]
    pop edi
    pop esi
    mov esp, ebp
    pop ebp
    ret

    align 16, db 0xcc
fine:                                   ; 0x4010a0
    push edi
    push 5
    mov edi, buf
    call plain
    mov [out], eax
    pop edi
    ret

    align 16, db 0xcc
probed:                                 ; 0x4010c0
    push ebp
    mov ebp, esp
    mov eax, 0x1008
    call probe
    mov eax, [ecx]
    test edx, edx
    jz .z
    imul eax, edx
.z:
    mov [ebp-0x1000], eax
    mov ecx, buf
    mov edx, 9
    call relayed
    add eax, [ebp-0x1000]
    mov esp, ebp
    pop ebp
    ret

    align 16, db 0xcc
probe:                                  ; 0x401100
    push ecx
    lea ecx, [esp+4]
    sub ecx, eax
    mov eax, [esp+4]
    mov [ecx], eax
    mov eax, ecx
    pop ecx
    mov esp, eax
    ret

    align 16, db 0xcc
relayed:                                ; 0x401120
    push ebp
    mov ebp, esp
    mov eax, 0x1008
    call probe
    mov [ebp-0x1000], edx
    call reader
    add eax, [ebp-0x1000]
    mov esp, ebp
    pop ebp
    ret

    align 16, db 0xcc
reader:                                 ; 0x401150
    mov eax, [ecx]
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
tag: db 'argument', 0

section .data
buf: dd 1, 2, buf, 4, 5, 6, 7, 8
out: dd 0
hook: dd 0

%include "pe32_data_end.inc"
