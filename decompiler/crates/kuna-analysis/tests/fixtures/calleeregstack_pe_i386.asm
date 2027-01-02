; Clean-room repro for `calleereginputs usercall` on functions that only push
; EAX, ECX or EDX for a call (#2122).
;
;   sink3(a, b, c)       `ret 12`, reads all three words.
;   sink1c(a)            cdecl, reads its word.
;   tagsink(tag, v)      `ret 8`, reads only v: `tag` is an empty class.
;   floatsink(f)         `ret 4`, reads f as a float.
;   objsink(obj)         `ret 4`, reads the object's only field.
;
; Every caller sets the register each of these is pushed with:
;
;   handed(EAX a, b)     sink3(b, a, b): the value pushed is an argument.
;   cleaned(EAX a)       sink1c(a), popped by the caller.
;   imported(EAX ms)     Sleep(ms), which has no code here but is declared.
;   again(EAX v, n)      sink3(v, n, 1), then itself with EAX set.
;   pair(ECX a, EDX b)   sink3(b, a, b).
;
; and none of these takes one:
;
;   reserved()           `push eax` makes room for a local below sink3's words.
;   tagged()             `push eax` is the empty class tagsink never reads.
;   floated()            `push eax` is overwritten by `fstp [esp]`.
;   built()              `push eax`, `mov ecx,esp`: the object is written there.
;   zeroed()             `xor ecx,ecx` and `sbb edx,edx` before the pushes.
;   unset(EAX)           pushed for sink1c, but one caller leaves EAX alone.
;
; Build: nasm -f bin -DRICH -I . -o calleeregstack_pe_i386.exe calleeregstack_pe_i386.asm
%define IMAGE_DLL 0
%include "pe32_data.inc"

section .text

entry:                                  ; 0x401000
    call callers
    call callers2
    call callers3
    ret

    align 16, db 0xcc
sink3:                                  ; 0x401010
    mov eax, [esp+4]
    imul eax, [esp+8]
    sub eax, [esp+12]
    add [out], eax
    ret 12

    align 16, db 0xcc
sink1c:                                 ; 0x401030
    mov eax, [esp+4]
    add [out], eax
    ret

    align 16, db 0xcc
tagsink:                                ; 0x401040
    mov eax, [esp+8]
    xor [out], eax
    ret 8

    align 16, db 0xcc
floatsink:                              ; 0x401050
    fld dword [esp+4]
    fstp dword [out]
    ret 4

    align 16, db 0xcc
objsink:                                ; 0x401060
    mov eax, [esp+4]
    sub [out], eax
    ret 4

    align 16, db 0xcc
handed:                                 ; 0x401070
    push dword [esp+4]
    push eax
    push dword [esp+12]
    call sink3
    ret 4

    align 16, db 0xcc
cleaned:                                ; 0x401090
    push eax
    call sink1c
    add esp, 4
    inc dword [out]
    ret

    align 16, db 0xcc
imported:                               ; 0x4010a0
    push eax
    call [iat_sleep]
    dec dword [out]
    ret

    align 16, db 0xcc
again:                                  ; 0x4010b0
    push 1
    push dword [esp+8]
    push eax
    call sink3
    cmp dword [out], 0
    je .done
    push 0
    mov eax, 9
    call again
.done:
    ret 4

    align 16, db 0xcc
reserved:                               ; 0x4010e0
    push eax
    push 3
    push 2
    push 1
    call sink3
    mov eax, [out]
    mov [esp], eax
    add eax, [esp]
    pop ecx
    ret

    align 16, db 0xcc
tagged:                                 ; 0x401100
    push 6
    push eax
    call tagsink
    inc dword [out]
    ret

    align 16, db 0xcc
floated:                                ; 0x401110
    fld dword [half]
    push eax
    fstp dword [esp]
    call floatsink
    inc dword [out]
    ret

    align 16, db 0xcc
built:                                  ; 0x401130
    push eax
    mov ecx, esp
    mov dword [ecx], 5
    call objsink
    inc dword [out]
    ret

    align 16, db 0xcc
zeroed:                                 ; 0x401150
    xor ecx, ecx
    cmp dword [out], 1
    sbb edx, edx
    push ecx
    push edx
    push ecx
    call sink3
    ret

    align 16, db 0xcc
unset:                                  ; 0x401170
    push eax
    call sink1c
    pop ecx
    inc dword [out]
    ret

    align 16, db 0xcc
callers:                                ; 0x401180
    push 4
    mov eax, 7
    call handed
    mov eax, 11
    call cleaned
    mov eax, 20
    call imported
    push 2
    mov eax, 8
    call again
    mov eax, 12
    call unset
    mov eax, 3
    call reserved
    ret

    align 16, db 0xcc
callers2:                               ; 0x4011d0
    call unset
    mov eax, 1
    call tagged
    mov eax, 1
    call floated
    mov eax, 1
    call built
    mov ecx, 1
    mov edx, 2
    call zeroed
    ret

    align 16, db 0xcc
pair:                                   ; 0x401210
    push edx
    push ecx
    push edx
    call sink3
    ret

    align 16, db 0xcc
callers3:                               ; 0x401220
    mov ecx, 5
    mov edx, 6
    call pair
    mov ecx, [out]
    mov edx, 9
    call pair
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
    align 4, db 0
half: dd 0.5

section .data
out: dd 0

%include "pe32_data_end.inc"
