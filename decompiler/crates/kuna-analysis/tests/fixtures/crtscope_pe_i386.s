# kuna fixture: string and memory routines of the program's own writing that a
# function reaches only in ways a walk of its code does not see. No symbols; each
# routine is called once more by start, and nothing is imported.
#   by_case     (0x401000): `int ByCase(int k, void *d, const void *s, unsigned n)`: a
#                           switch through a table in .rdata whose case 2, placed
#                           after the routines, calls copy(d, s, n).
#   by_register (0x401030): jumps through eax to code after the routines that calls
#                           measure(s).
#   by_sum      (0x401040): calls zero's address plus the distance from zero to fill
#                           with (d, 0, n).
#   by_slot     (0x401060): calls through a word in the code section that holds dup.
#   by_pointer  (0x401080): passes entry 2 of a table in .rdata, read through a
#                           pointer in .rdata, to one: that entry is order.
#   by_return   (0x4010a0): pushes the address of code after the routines and
#                           returns to it; that code calls copy(d, s, n).
#   copy (memcpy, 0x4010b0), measure (strlen), fill (memset), dup (strcpy),
#   order (strcmp), zero (0x401150) and one (0x401160), which return 0 and 1, and
#   start (0x4011c0).
#
# Build (clang 21.1.8, LLD 21.1.8; /Brepro makes it byte-reproducible):
#   clang --target=i686-pc-windows-msvc -c crtscope_pe_i386.s -o c.obj
#   lld-link /nologo /entry:start /subsystem:console /nodefaultlib /base:0x400000 \
#     /fixed /safeseh:no /opt:noref /Brepro /out:crtscope_pe_i386.exe c.obj
    .intel_syntax noprefix
    .text
_by_case:
    mov eax, dword ptr [esp + 4]
    cmp eax, 3
    ja 9f
    jmp dword ptr [4 * eax + _cases]
_case0:
    mov eax, 10
    ret
_case1:
    mov eax, 11
    ret
_case3:
    mov eax, 13
    ret
9:
    xor eax, eax
    ret

    .p2align 4, 0xcc
_by_register:
    mov eax, offset _far
    jmp eax

    .p2align 4, 0xcc
_by_sum:
    mov eax, offset _zero
    .att_syntax
    addl $(_fill - _zero), %eax
    .intel_syntax noprefix
    push dword ptr [esp + 8]
    push 0
    push dword ptr [esp + 12]
    call eax
    add esp, 12
    ret

    .p2align 4, 0xcc
_by_slot:
    push dword ptr [esp + 8]
    push dword ptr [esp + 8]
    call dword ptr [_slot]
    add esp, 8
    ret
    .p2align 2
_slot:
    .long _dup

    .p2align 4, 0xcc
_by_pointer:
    mov eax, dword ptr [_table_pointer]
    mov eax, dword ptr [eax + 8]
    push eax
    call _one
    add esp, 4
    ret

    .p2align 4, 0xcc
_by_return:
    .byte 0x68                          # push offset _back
    .long _back
    ret

    .p2align 4, 0xcc
_copy:
    mov eax, dword ptr [esp + 4]
    mov edx, dword ptr [esp + 8]
    mov ecx, dword ptr [esp + 12]
    test ecx, ecx
    jz 2f
    push ebx
    push edi
    mov edi, eax
1:
    mov bl, byte ptr [edx]
    mov byte ptr [edi], bl
    inc edx
    inc edi
    dec ecx
    jnz 1b
    pop edi
    pop ebx
2:
    ret

    .p2align 4, 0xcc
_measure:
    mov eax, dword ptr [esp + 4]
    mov ecx, eax
1:
    cmp byte ptr [ecx], 0
    je 2f
    inc ecx
    jmp 1b
2:
    sub ecx, eax
    mov eax, ecx
    ret

    .p2align 4, 0xcc
_fill:
    mov eax, dword ptr [esp + 4]
    mov edx, dword ptr [esp + 8]
    mov ecx, dword ptr [esp + 12]
    test ecx, ecx
    jz 2f
    push edi
    mov edi, eax
1:
    mov byte ptr [edi], dl
    inc edi
    dec ecx
    jnz 1b
    pop edi
2:
    ret

    .p2align 4, 0xcc
_dup:
    mov eax, dword ptr [esp + 4]
    mov edx, dword ptr [esp + 8]
    mov ecx, eax
1:
    mov cl, byte ptr [edx]
    inc edx
    mov byte ptr [eax], cl
    inc eax
    test cl, cl
    jnz 1b
    mov eax, dword ptr [esp + 4]
    ret

    .p2align 4, 0xcc
_order:
    mov ecx, dword ptr [esp + 4]
    mov edx, dword ptr [esp + 8]
1:
    mov al, byte ptr [ecx]
    cmp al, byte ptr [edx]
    jne 2f
    inc ecx
    inc edx
    test al, al
    jnz 1b
    xor eax, eax
    ret
2:
    sbb eax, eax
    or eax, 1
    ret

    .p2align 4, 0xcc
_zero:
    xor eax, eax
    ret

    .p2align 4, 0xcc
_one:
    mov eax, 1
    ret

    .p2align 4, 0xcc
_case2:
    push dword ptr [esp + 16]
    push dword ptr [esp + 16]
    push dword ptr [esp + 16]
    call _copy
    add esp, 12
    mov eax, 12
    ret

    .p2align 4, 0xcc
_far:
    push dword ptr [esp + 4]
    call _measure
    add esp, 4
    ret

    .p2align 4, 0xcc
_back:
    push dword ptr [esp + 12]
    push dword ptr [esp + 12]
    push dword ptr [esp + 12]
    call _copy
    add esp, 12
    ret

    .p2align 4, 0xcc
    .globl _start
_start:
    push 0
    push 0
    push 0
    push 1
    call _by_case
    add esp, 16
    call _by_register
    call _by_sum
    call _by_slot
    call _by_pointer
    call _by_return
    call _zero
    push 0
    push 0
    push 0
    call _copy
    add esp, 12
    push 0
    call _measure
    add esp, 4
    push 0
    push 0
    push 0
    call _fill
    add esp, 12
    push 0
    push 0
    call _dup
    add esp, 8
    push 0
    push 0
    call _order
    add esp, 8
    ret

    .section .rdata,"dr"
    .p2align 2
_cases:
    .long _case0, _case1, _case2, _case3
_table_pointer:
    .long _table
_table:
    .long _zero, _one, _order
