; Clean-room repro for calleereginputs `usercall`: EAX, EDX and ECX arguments
; of static functions MSVC /O2 gives a custom convention (#2122).
;
;   eaxarg(EAX a, b)   adds its stack argument to EAX. Called with EAX set by a
;                      `mov`, and from `forward` with EAX copied from EBX.
;   chained(EAX a)     multiplies EAX; called with the result of the call before
;                      it still in EAX.
;   edxlate(EAX, EDX)  reads EDX only past a branch, which the opening-line decode
;                      `on` uses does not reach.
;   ecxlate(EAX, ECX)  reads [ecx] only past a branch, likewise.
;   slot(b)            `push eax` only reserves a local it overwrites at once;
;                      EAX is no argument.
;   forward(EAX a)     hands its EAX on to eaxarg (through EBX), so it reads EAX
;                      only once eaxarg is known to take it: a second round.
;   eaxhalf(EAX a)     its one site is the first instruction of `unset`, whose EAX
;                      is its own incoming value -> not decided.
;   sehish(EAX a)      links an SEH frame through fs:[0] and reads EAX: an SEH
;                      helper's frame protocol -> not decided.
;   unset()            calls eaxhalf without writing EAX.
;   bytelocal()        `push ecx` reserves a local, `mov byte [ebp-1],al` clears
;                      its top byte and its address goes to a call: ECX's other
;                      bytes only sit in the slot -> not decided.
;   stackarg(ECX, EDX) tests EDX and pushes ECX for a cdecl call: a register
;                      read only as a stack argument may be a reserved slot ->
;                      not decided (left to `custom`).
; The `tag` string in .data is where a test writes a vendor name.

; Build: nasm -f bin -I . -o calleeregeax_pe_i386.exe calleeregeax_pe_i386.asm
; and, behind a Rich header:
;        nasm -f bin -DRICH -I . -o calleeregrich_pe_i386.exe calleeregeax_pe_i386.asm
%define IMAGE_DLL 0
%include "pe32_data.inc"

section .text

eaxarg:                                 ; 0x401000
    add eax, [esp+4]
    ret 4

    align 16, db 0xcc
chained:                                ; 0x401010
    imul eax, eax, 3
    add eax, [out]
    ret

    align 16, db 0xcc
edxlate:                                ; 0x401020
    test eax, eax
    jz .z
    lea eax, [eax+edx*2]
    ret
.z:
    mov eax, edx
    ret

    align 16, db 0xcc
ecxlate:                                ; 0x401030
    test eax, eax
    jz .z
    add eax, [ecx]
    ret
.z:
    mov eax, [ecx+4]
    ret

    align 16, db 0xcc
slot:                                   ; 0x401040
    push eax
    mov dword [esp], 7
    mov eax, [esp]
    add eax, [esp+8]
    pop ecx
    ret 4

    align 16, db 0xcc
forward:                                ; 0x401060
    push ebx
    mov ebx, eax
    push 9
    mov eax, ebx
    call eaxarg
    pop ebx
    ret

    align 16, db 0xcc
eaxhalf:                                ; 0x401070
    add eax, [buf]
    ret

    align 16, db 0xcc
sehish:                                 ; 0x401080
    mov ecx, [fs:0]
    mov [buf+4], ecx
    add eax, [buf+4]
    ret

    align 16, db 0xcc
unset:                                  ; 0x4010a0
    call eaxhalf
    add eax, 1
    ret

    align 16, db 0xcc
entry:                                  ; 0x4010b0
    push ebx
    ; eaxarg: EAX set by a mov
    push 3
    mov eax, 5
    call eaxarg
    ; chained: EAX is the result of the call before it
    call chained
    mov [out], eax
    ; edxlate: EAX and EDX set after the last call
    mov edx, [out]
    mov eax, 2
    call edxlate
    add [out], eax
    ; ecxlate: EAX and ECX set after the last call
    mov ecx, buf
    mov eax, [out]
    call ecxlate
    add [out], eax
    ; slot: EAX holds the last result, which slot never reads
    push 4
    call slot
    add [out], eax
    ; forward: EAX set by a mov
    mov eax, 6
    call forward
    add [out], eax
    ; unset reaches eaxhalf with its own incoming EAX
    mov eax, 8
    call unset
    add [out], eax
    ; sehish: EAX set by a mov
    mov eax, [out]
    call sehish
    add [out], eax
    ; bytelocal: ECX set by a mov, but only its reserved slot holds it
    mov ecx, buf
    call bytelocal
    add [out], eax
    ; stackarg: ECX and EDX set by a mov
    mov ecx, 3
    mov edx, [out]
    call stackarg
    add [out], eax
    mov eax, [out]
    pop ebx
    ret

    align 16, db 0xcc
bytelocal:
    push ebp
    mov ebp, esp
    push ecx
    xor eax, eax
    mov byte [ebp-1], al
    lea eax, [ebp-1]
    push eax
    call setbyte
    movzx eax, byte [ebp-1]
    mov esp, ebp
    pop ebp
    ret

    align 16, db 0xcc
setbyte:
    mov eax, [esp+4]
    mov byte [eax], 1
    ret 4

    align 16, db 0xcc
stackarg:
    test edx, edx
    jle .z
    push ecx
    push edx
    call cdeclsum
    add esp, 8
    ret
.z:
    xor eax, eax
    ret

    align 16, db 0xcc
cdeclsum:
    mov eax, [esp+4]
    add eax, [esp+8]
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
tag: db 'Acmecor', 0

%include "pe32_data_end.inc"
