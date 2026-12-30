; Clean-room repro for the arguments a `calleereginputs` decision has to keep
; where the finished body or the callee does not show them (#2122).
;
;   message(ESI ctx, ECX ap, fmt)
;                  after `sub esp,N` it pushes ECX for an import and reads ESI.
;                  The finished body shows ECX as one stack argument, which a
;                  slot a prologue `push ecx` reserves looks the same as. Taking
;                  ESI alone would drop `ap` from the call.
;   guts(ECX s, EDX buf, len)
;                  stores EDX into a structure on its frame and hands the
;                  structure's address to a callback, so no operation of the
;                  finished body reads EDX. Taking ECX alone would print the
;                  field uninitialized.
;   guess_stub, guess_ptr, guess_wide
;                  the shape of `guessed` in calleeregloss_pe_i386.asm: the
;                  reload for their own EDI callee would take "argument" from the
;                  call before it. That call is to an import through a `jmp
;                  [iat]` stub, through a pointer, and to a callee that pops two
;                  arguments and reads one, so no callee's parameter count says
;                  an argument is missing.
;   keeps(p)       holds `p` in EDX across a call to `mix`.
;   mix(EAX a, EBX b)
;                  writes EBX without saving it and leaves EDX alone.
;   trap(EDI p)    ends a path in an `int3`, which prints with the slot its
;                  `push ecx` reserves as an argument until EDI is taken.
;   init(ESI p)    prints the same slot as a fourth argument of `report`, which
;                  takes four, until ESI is taken.
;   report(a, b, c, d)
;   rest()         calls trap, init and report, then:
;   nonzero(p, n)  returns a bool, so the caller's EAX reaches its return, and
;                  is padded with `add eax,0` and `nop dword [eax+eax+0]`,
;                  which read nothing.
;   byval(p)       builds a by-value argument in the slot its `push ecx`
;                  reserves below the frame (`mov ecx,esp`, then a copy).
;   tagged(x)      passes the slot its `push ecx` reserves to `pick`, which
;                  pops it but reads only the argument before it (an empty tag).
;   relay(ECX p)   pushes ECX below its frame for `pick`, which reads it.
;   relay2(ECX p)  pushes ECX below its frame for `first`, past the one argument
;                  it reads; `first` pops nothing, so it may be variadic.
;
; Build: nasm -f bin -DRICH -I . -o calleeregkeep_pe_i386.exe calleeregkeep_pe_i386.asm
%define IMAGE_DLL 0
%include "pe32_data.inc"

; An EDI argument read only past a branch, and the caller that reloads it. %1 is
; the pushes and the call that would lose "argument".
%macro guess 1
    align 16, db 0xcc
%%callee:
    mov eax, [esp+4]
    test eax, eax
    jz .z
    add eax, [edi]
.z:
    ret 4

    align 16, db 0xcc
guess_%1:
    push ebp
    mov ebp, esp
    push esi
    push edi
    sub esp, 8
    mov dword [esp+4], buf
    call_%1 tag
    call_%1 7
    call [hook]
    mov esi, [esp+4]
    mov edi, [esi+8]
    push 3
    call %%callee
    mov [out], eax
    lea esp, [ebp-8]
    pop edi
    pop esi
    mov esp, ebp
    pop ebp
    ret
%endmacro
%macro call_stub 1
    push %1
    call stub
%endmacro
%macro call_ptr 1
    mov eax, [hook]
    push %1
    call eax
%endmacro
%macro call_wide 1
    push 1
    push %1
    call wide
%endmacro

section .text

entry:                                  ; 0x401000
    push esi
    call guess_stub
    call guess_ptr
    call guess_wide
    mov esi, buf
    push 6
    pop ecx
    push tag
    call message
    mov ecx, buf
    push 9
    pop edx
    push 4
    call guts
    add esp, 8
    mov [out], eax
    push out
    call keeps
    pop ecx
    call rest
    pop esi
    ret

    align 16, db 0xcc
message:                                ; 0x401050
    push ebp
    mov ebp, esp
    sub esp, 0x40
    mov eax, [ebp+8]
    push ecx
    push eax
    lea eax, [ebp-0x40]
    push 0x40
    push eax
    call [__imp_Format]
    mov edx, [esi+8]
    lea ecx, [ebp-0x40]
    push ecx
    push esi
    call edx
    add esp, 0x18
    mov esp, ebp
    pop ebp
    ret

    align 16, db 0xcc
guts:                                   ; 0x401080
    push ebp
    mov ebp, esp
    and esp, 0xfffffff8
    mov eax, [ebp+8]
    sub esp, 0x10
    test eax, eax
    jz .z
    push dword [ecx+4]
    mov [esp+8], eax
    lea eax, [esp+4]
    push eax
    mov [esp+0x10], edx
    push callback
    call run
    add esp, 0xc
    mov eax, [esp+8]
.z:
    mov esp, ebp
    pop ebp
    ret

    align 16, db 0xcc
run:                                    ; 0x4010c0
    push dword [esp+0xc]
    push dword [esp+0xc]
    call [esp+0xc]
    add esp, 8
    ret

    align 16, db 0xcc
callback:                               ; 0x4010d0
    mov eax, [esp+4]
    mov ecx, [eax+8]
    add [eax+4], ecx
    ret

    align 16, db 0xcc
stub:                                   ; 0x4010e0
    jmp [__imp_FooBar]

    align 16, db 0xcc
wide:                                   ; 0x4010f0
    mov eax, [esp+4]
    add [out], eax
    ret 8

    guess stub                          ; 0x401100, 0x401110
    guess ptr                           ; 0x401160, 0x401170
    guess wide                          ; 0x4011c0, 0x4011d0

    align 16, db 0xcc
keeps:                                  ; 0x401220
    push ebx
    mov edx, [esp+8]
    mov eax, 3
    mov ebx, 5
    call mix
    mov [edx], eax
    pop ebx
    ret

    align 16, db 0xcc
mix:                                    ; 0x401240
    add ebx, eax
    lea eax, [ebx+ebx*2]
    ret

    align 16, db 0xcc
trap:                                   ; 0x401250
    push ecx
    cmp dword [edi+4], 0
    push esi
    jnz .set
    call [hook]
    mov [edi+4], eax
    test eax, eax
    jz .out
.set:
    mov eax, [edi+4]
    mov ecx, -1
    sub ecx, eax
    mov [eax], ecx
    lea esi, [edi+8]
    test esi, esi
    jz .fail
    mov [esi], eax
.out:
    pop esi
    pop ecx
    ret
.fail:
    push 0
    push 0
    push 1
    push 0xc0000005
    call [__imp_RaiseException]
    int3

    align 16, db 0xcc
init:                                   ; 0x401290
    push ecx
    test esi, esi
    jz .bad
    mov eax, [esi]
    test eax, eax
    jz .bad
    mov eax, [eax+0x1c]
    push esi
    call eax
    add esp, 4
    pop ecx
    ret
.bad:
    push 0x7b
    push tag
    push 6
    call report
    add esp, 12
    pop ecx
    ret

    align 16, db 0xcc
report:                                 ; 0x4012c0
    mov eax, [esp+4]
    add eax, [esp+8]
    add eax, [esp+0xc]
    add eax, [esp+0x10]
    mov [out], eax
    ret

    align 16, db 0xcc
rest:                                   ; 0x4012e0
    push esi
    push edi
    mov edi, buf
    call trap
    mov esi, buf
    call init
    push 9
    push 8
    push 7
    push 6
    call report
    add esp, 16
    push 5
    push buf
    call nonzero
    add esp, 8
    mov [out], eax
    push 6
    push buf
    call nonzero
    add esp, 8
    mov [out], eax
    mov ecx, [buf]
    push ecx
    call byval
    add esp, 4
    mov [out], eax
    mov ecx, [buf+8]
    push ecx
    call tagged
    add esp, 4
    mov [out], eax
    mov ecx, buf
    call relay
    mov [out], eax
    mov ecx, buf
    call relay2
    mov [out], eax
    pop edi
    pop esi
    ret

    align 16, db 0xcc
nonzero:
    mov ecx, [esp+4]
    mov edx, [esp+8]
    db 0x05, 0, 0, 0, 0                 ; add eax,0 (MSVC's npad 5)
    db 0x0f, 0x1f, 0x44, 0, 0           ; nop dword [eax+eax+0]
.l:
    cmp byte [ecx], 0
    jz .no
    inc ecx
    dec edx
    jnz .l
    mov al, 1
    ret
.no:
    xor al, al
    ret

    align 16, db 0xcc
copy:                                   ; __thiscall copy(dst, src)
    push esi
    mov esi, ecx
    mov eax, [esp+8]
    mov eax, [eax]
    mov [esi], eax
    mov eax, esi
    pop esi
    ret 4

    align 16, db 0xcc
consume:
    mov eax, [esp+4]
    add eax, 8
    ret

    align 16, db 0xcc
byval:
    push ebp
    mov ebp, esp
    sub esp, 8
    mov eax, [ebp+8]
    push ecx
    mov ecx, esp
    push eax
    call copy
    call consume
    add esp, 4
    inc eax
    mov esp, ebp
    pop ebp
    ret

    align 16, db 0xcc
first:
    mov eax, [esp+4]
    mov eax, [eax]
    ret

    align 16, db 0xcc
pick:                                   ; __stdcall pick(p, tag)
    mov eax, [esp+4]
    mov eax, [eax]
    ret 8

    align 16, db 0xcc
tagged:
    push ebp
    mov ebp, esp
    sub esp, 8
    mov eax, [ebp+8]
    mov [ebp-4], eax
    push ecx
    lea eax, [ebp-4]
    push eax
    call pick
    mov esp, ebp
    pop ebp
    ret

    align 16, db 0xcc
relay:
    sub esp, 8
    push 0
    push ecx
    call pick
    add esp, 8
    ret

    align 16, db 0xcc
relay2:
    sub esp, 8
    push ecx
    push 7
    call first
    add esp, 16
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
__imp_Format: dd RVA(hn_format)
__imp_RaiseException: dd RVA(hn_raise)
    dd 0
iat_end:
ilt_foo: dd RVA(hn_foobar), RVA(hn_format), RVA(hn_raise), 0
hn_foobar: dw 0
    db 'FooBar', 0
    align 2, db 0
hn_format: dw 0
    db 'Format', 0
    align 2, db 0
hn_raise: dw 0
    db 'RaiseException', 0
    align 2, db 0
dll_foo: db 'foo.dll', 0
tag: db 'argument', 0

section .data
buf: dd 1, 2, buf, 4, 5, 6, 7, 8
out: dd 0
hook: dd 0

%include "pe32_data_end.inc"
