; Clean-room repro: the functions around the startup code of a 32-bit MSVC program,
; most of which nothing calls.
;
;   pre_c_init      0x4012ce  named by the initializer table xi_a..xi_z, both ends
;   post_pgo_init   0x4012f1  of which `common_main` passes to `run_table_e`
;   pre_cpp_init    0x4012f9  named by xc_a..xc_z
;   common_main     0x401305  reached only by the entry point's `jmp`; its
;                             `__except` filter and handler only through the
;                             scope table
;   report, flush             reached only by the `jmp` that ends `check_cookie`
;                             and `finish`
;
; Four wrappers open with `push eax; call`, so the gap walk takes that for a
; prologue. `pre_c_init` and the filter have the same pair inside, on a 4-byte
; boundary.
;
; Three lookalikes are not functions: `labels` holds code addresses and its two ends
; are passed to a routine, which only adds the words up; `left.tail` is a block of
; `left` behind `right`, which uses the frame `left` built; and `hop.after` is where
; `drop_return` jumps back to, behind the call of it and a byte nothing executes.
;
; `late_init`, an initializer too, calls what the last five stand beside. Nothing
; names `behind_factor`, `behind_iid` and `except_handler`, which start right behind
; a constant that decodes as code: the factor `scaled` multiplies by, the
; identifier `identifier` returns, and the text MSVC puts in front of
; `_except_handler3`. `split.far` is a block of `split` behind `behind_factor`,
; which uses no frame and jumps back into `split`.
;
; `behind_table`, `behind_odd_iid`, `behind_text` and `behind_fill` open with the
; common pair and build no frame. What lies in front of them decodes, without a
; break, as code that runs into them: `mov edi,edi` and a switch table, an identifier
; behind an odd number of zeros, a string, and the `add eax,0` MASM aligns with.
;
; Nothing but the filter calls `filter_helper`, so it is found only where the walk reads
; the filter, which is no function.
;
; Build: nasm -f bin -I . -o crtstart_pe_i386.exe crtstart_pe_i386.asm
%define IMAGE_DLL 0
%define LEAVES 12
%include "pe32_data.inc"

section .text

%assign i 0
%rep LEAVES
leaf%[i]:
    mov eax, [esp+4]
    add eax, i + 1
    ret
    align 16, db 0xcc
%assign i i+1
%endrep

%assign i 0
%rep 4
wrap%[i]:
    push eax
    call leaf%[i]
    pop ecx
    ret
    align 16, db 0xcc
%assign i i+1
%endrep

run_table:                              ; _initterm(first, last)
    push esi
    mov esi, [esp+8]
.next:
    cmp esi, [esp+12]
    jae .done
    mov eax, [esi]
    test eax, eax
    jz .skip
    call eax
.skip:
    add esi, 4
    jmp .next
.done:
    pop esi
    ret
    align 16, db 0xcc

run_table_e:                            ; _initterm_e(first, last)
    push esi
    mov esi, [esp+8]
.next:
    xor eax, eax
    cmp esi, [esp+12]
    jae .done
    mov eax, [esi]
    add esi, 4
    test eax, eax
    jz .next
    call eax
    test eax, eax
    jz .next
.done:
    pop esi
    ret
    align 16, db 0xcc

add_up:                                 ; the sum of the words of [first, last)
    mov edx, [esp+4]
    xor eax, eax
.next:
    cmp edx, [esp+8]
    jae .done
    add eax, [edx]
    add edx, 4
    jmp .next
.done:
    ret
    align 16, db 0xcc

user_main:
    mov ecx, [cookie]
    call check_cookie
    push labels_end
    push labels
    call add_up
    add esp, 8
    push eax
    call left
    pop ecx
    push eax
    call right
    pop ecx
    call finish
%assign i 0
%rep LEAVES
    push i
    call leaf%[i]
    pop ecx
%assign i i+1
%endrep
%assign i 0
%rep 4
    call wrap%[i]
%assign i i+1
%endrep
    ret
    align 16, db 0xcc

left:
    push ebp
    mov ebp, esp
    cmp dword [ebp+8], 0
    je .zero
    jmp .tail
.zero:
    mov eax, 1
    pop ebp
    ret
    align 16, db 0xcc

right:
    mov eax, [esp+4]
    imul eax, eax, 3
    ret
    align 16, db 0xcc

left.tail:
    mov eax, [ebp+8]
    sub eax, 2
    pop ebp
    ret
    align 16, db 0xcc

finish:
    push 1
    call leaf0
    pop ecx
    jmp flush
    align 16, db 0xcc

report:
    push eax
    call leaf1
    pop ecx
    ret
    align 16, db 0xcc


seh_prolog:                             ; __SEH_prolog4(scope table, size of the locals)
    push leaf7
    push dword [fs:0]
    mov eax, [esp+16]
    mov [esp+16], ebp
    lea ebp, [esp+16]
    sub esp, eax
    push ebx
    push esi
    push edi
    mov [ebp-24], esp
    push dword [ebp-8]
    mov eax, [ebp-4]
    mov dword [ebp-4], -2
    mov [ebp-8], eax
    lea eax, [ebp-16]
    mov [fs:0], eax
    ret
    align 16, db 0xcc

flush:
    mov eax, [mode]
    and dword [mode], 0
    ret
    align 16, db 0xcc
check_cookie:
    cmp ecx, [cookie]
    jne .fail
    ret
.fail:
    jmp strict near report

pre_c_init:
    push esi
    push 1
    call leaf2
    add esp, 4
    call leaf3
    mov esi, eax
    push eax                            ; the pair inside, on a 4-byte boundary
    call leaf4
    pop ecx
    mov [mode], esi
    xor eax, eax
    pop esi
    ret

post_pgo_init:
    call leaf5
    xor eax, eax
    ret

pre_cpp_init:
    push finish
    call leaf6
    pop ecx
    ret

common_main:
    push 20
    push scope_table
    call seh_prolog
    and dword [ebp-4], 0
    push xi_z
    push xi_a
    call run_table_e
    pop ecx
    pop ecx
    test eax, eax
    jnz .failed
    push xc_z
    push xc_a
    call run_table
    pop ecx
    pop ecx
    call user_main
    mov dword [ebp-4], -2
    jmp .leave
.filter:                                ; reached through scope_table
    mov ecx, [ebp-20]
    mov eax, [ecx]
    mov eax, [eax]
    mov [ebp-32], eax
    push ecx
    push eax                            ; the pair again
    call filter_helper
    pop ecx
    pop ecx
    ret
.handler:
    mov esp, [ebp-24]
    mov dword [ebp-4], -2
    mov eax, [ebp-32]
.leave:
    mov ecx, [ebp-16]
    mov [fs:0], ecx
    pop ecx
    pop edi
    pop esi
    pop ebx
    leave
    ret
.failed:
    push 255
    call [imp_ExitProcess]
    int3

entry:
    call init_cookie
    jmp common_main

init_cookie:
    call [imp_GetTickCount]
    mov [cookie], eax
    call hop
    ret
    align 16, db 0xcc

hop:
    call drop_return
    db 0x39
.after:
    mov eax, [mode]
    ret
    align 16, db 0xcc

drop_return:
    add esp, 4
    jmp hop.after
    align 16, db 0xcc

late_init:
%assign i 0
%rep 4
    push i
    call framed%[i]
    pop ecx
%assign i i+1
%endrep
    push 0
    call split
    call scaled
    pop ecx
    call identifier
    ret
    align 16, db 0xcc

%assign i 0
%rep 4
framed%[i]:
    push ebp
    mov ebp, esp
    mov eax, [ebp+8]
    sub eax, i + 1
    pop ebp
    ret
    align 16, db 0xcc
%assign i i+1
%endrep

split:
    push esi
    mov esi, [esp+8]
    test esi, esi
    jnz .joined
    jmp strict near .far
.joined:
    lea eax, [esi+esi*2]
    pop esi
    ret
    align 16, db 0xcc

scaled:
    fild dword [esp+4]
    fmul dword [.factor]
    ret
    align 4, db 0x90
.factor: dd 0x461c4000                  ; 10000.0

behind_factor:
    push ebp
    mov ebp, esp
    mov eax, [ebp+8]
    pop ebp
    ret 4
    align 16, db 0xcc

split.far:
    push 3
    call leaf0
    pop ecx
    mov esi, eax
    jmp split.joined
    align 16, db 0xcc

identifier:
    mov eax, .iid
    ret
    align 4, db 0x90
.iid: dd 0, 0, 0x000000c0, 0x46000000    ; IID_IUnknown

behind_iid:
    push ebp
    mov ebp, esp
    mov eax, [ebp+12]
    pop ebp
    ret 8
    align 16, db 0xcc

    db 'VC20XC00'
except_handler:                         ; _except_handler3
    push ebp
    mov ebp, esp
    sub esp, 8
    mov eax, [ebp+8]
    mov esp, ebp
    pop ebp
    ret
    align 16, db 0xcc

text:
    mov eax, .text
    ret
    times 14 - ($ - $$) % 16 + 1 db 0xcc
    db 0
.text: db 'JumpID("","%s")', 0

behind_text:
    push eax
    call leaf11
    pop ecx
    ret
    align 16, db 0xcc

identifier_2:
    mov eax, .iid
    ret
    db 0xcc
    times 9 db 0
.iid: dd 0, 0, 0x000000c0, 0x46000000

behind_odd_iid:
    push eax
    call leaf10
    pop ecx
    ret
    align 16, db 0xcc

chooser:
    mov eax, [esp+4]
    cmp eax, 2
    ja .other
    jmp [.table+eax*4]
    times 0x401566 - 0x401000 - ($ - $$) db 0xcc
.same:                                  ; `66 15 40 00` is `adc ax,40h`
    add eax, 1
    ret
.other:
    mov eax, [mode]
    inc eax
    inc eax
    ret
    mov edi, edi
.table: dd .same, .same, .same

behind_table:
    push eax
    call leaf9
    pop ecx
    ret
    align 16, db 0xcc

filled:
    mov eax, [mode]
    add eax, 11
    add eax, eax
    ret
    add eax, strict dword 0

behind_fill:
    push eax
    call leaf0
    pop ecx
    ret
    align 16, db 0xcc

filter_helper:
    xor eax, eax
    cmp [esp+4], eax
    setne al
    ret

section .rdata
import_dir:
    dd RVA(ilt), 0, 0, RVA(dll_kernel32), RVA(iat)
    times 5 dd 0
import_dir_end:
iat:
imp_GetTickCount: dd RVA(hn_gettickcount)
imp_ExitProcess:  dd RVA(hn_exitprocess)
    dd 0
iat_end:
ilt: dd RVA(hn_gettickcount), RVA(hn_exitprocess), 0
xi_a: dd 0, pre_c_init, post_pgo_init
xi_z: dd 0
xc_a: dd 0, pre_cpp_init, late_init, chooser, identifier_2, text, filled
xc_z: dd 0
labels: dd left.zero, run_table.next
labels_end: dd 0
scope_table: dd -2, 0, -40, 0, -2, common_main.filter, common_main.handler
hn_gettickcount: dw 0
    db 'GetTickCount', 0
    align 2, db 0
hn_exitprocess: dw 0
    db 'ExitProcess', 0
    align 2, db 0
dll_kernel32: db 'KERNEL32.dll', 0

section .data
cookie: dd 0
mode:   dd 0

%include "pe32_data_end.inc"
