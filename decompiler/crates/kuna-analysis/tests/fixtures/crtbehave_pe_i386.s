# kuna fixture: C string and memory routines of the program's own writing, with no
# symbols, and functions that differ from one of them in one way.
#   same    (0x401000): `int Same(const char *s, unsigned n)`: char buf[16];
#                       copies n bytes of s with move, then copy(buf, s) and
#                       `return compare(buf, "key") == 0`.
#   copy    (0x401040): strcpy, four bytes at a time.
#   compare (0x4010c0): strcmp, returning 0, 1 or -1.
#   move    (0x4010e0): memcpy with `rep movsd` and a jump table for the rest.
#   guarded (0x401140): copy, but a null source copies nothing.
#   ended   (0x401160): copy a byte at a time, returning the end.
#   keyed   (0x401180): copy a byte at a time, xoring each with a global that is 0
#                       in the file.
#   folded  (0x4011b0): compare, but 'A' equals 'a'.
#   thunk   (0x4011e0): a jump to copy.
#   start   (0x4011f0): calls each.
#
# Build (clang 21.0.0, LLD 21.0.0; /Brepro makes it byte-reproducible):
#   clang --target=i686-pc-windows-msvc -c crtbehave_pe_i386.s -o c.obj
#   lld-link /nologo /entry:start /subsystem:console /nodefaultlib /base:0x400000 \
#     /fixed /safeseh:no /opt:noref /Brepro /out:crtbehave_pe_i386.exe c.obj
    .intel_syntax noprefix
    .text
_same:
    push ebp
    mov ebp, esp
    sub esp, 16
    push dword ptr [ebp + 12]
    push dword ptr [ebp + 8]
    lea eax, [ebp - 16]
    push eax
    call _move
    push dword ptr [ebp + 8]
    lea eax, [ebp - 16]
    push eax
    call _copy
    .byte 0x68                          # push offset _key_text
    .long _key_text
    push eax
    call _compare
    add esp, 28
    neg eax
    sbb eax, eax
    inc eax
    mov esp, ebp
    pop ebp
    ret

    .p2align 6, 0xcc
_copy:
    push edi
    push esi
    mov edi, dword ptr [esp + 12]
    mov esi, dword ptr [esp + 16]
1:
    test esi, 3
    jnz 3f
    mov eax, dword ptr [esi]
    lea ecx, [eax - 0x01010101]
    not eax
    and ecx, eax
    test ecx, 0x80808080
    jnz 3f
    not eax
    mov dword ptr [edi], eax
    add esi, 4
    add edi, 4
    jmp 1b
3:
    mov al, byte ptr [esi]
    mov byte ptr [edi], al
    inc esi
    inc edi
    test al, al
    jnz 1b
    mov eax, dword ptr [esp + 12]
    pop esi
    pop edi
    ret

    .p2align 6, 0xcc
_compare:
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
_move:
    push esi
    push edi
    mov edi, dword ptr [esp + 12]
    mov esi, dword ptr [esp + 16]
    mov ecx, dword ptr [esp + 20]
    mov eax, ecx
    shr ecx, 2
    and eax, 3
    rep movsd
    jmp dword ptr [4 * eax + _rest]
_rest3:
    mov al, byte ptr [esi + 2]
    mov byte ptr [edi + 2], al
_rest2:
    mov al, byte ptr [esi + 1]
    mov byte ptr [edi + 1], al
_rest1:
    mov al, byte ptr [esi]
    mov byte ptr [edi], al
_rest0:
    mov eax, dword ptr [esp + 12]
    pop edi
    pop esi
    ret

    .p2align 6, 0xcc
_guarded:
    mov edx, dword ptr [esp + 8]
    mov ecx, dword ptr [esp + 4]
    test edx, edx
    jz 2f
1:
    mov al, byte ptr [edx]
    mov byte ptr [ecx], al
    inc edx
    inc ecx
    test al, al
    jnz 1b
2:
    mov eax, dword ptr [esp + 4]
    ret

    .p2align 5, 0xcc
_ended:
    mov edx, dword ptr [esp + 8]
    mov eax, dword ptr [esp + 4]
1:
    mov cl, byte ptr [edx]
    mov byte ptr [eax], cl
    inc edx
    inc eax
    test cl, cl
    jnz 1b
    dec eax
    ret

    .p2align 5, 0xcc
_keyed:
    push ebx
    mov edx, dword ptr [esp + 12]
    mov ecx, dword ptr [esp + 8]
1:
    mov al, byte ptr [edx]
    mov bl, al
    xor bl, byte ptr [_key]
    mov byte ptr [ecx], bl
    inc edx
    inc ecx
    test al, al
    jnz 1b
    mov eax, dword ptr [esp + 8]
    pop ebx
    ret

    .p2align 4, 0xcc
_folded:
    mov ecx, dword ptr [esp + 4]
    mov edx, dword ptr [esp + 8]
1:
    mov al, byte ptr [ecx]
    cmp al, 0x41
    jne 2f
    add al, 0x20
2:
    cmp al, byte ptr [edx]
    jne 3f
    inc ecx
    inc edx
    test al, al
    jnz 1b
    xor eax, eax
    ret
3:
    sbb eax, eax
    or eax, 1
    ret

    .p2align 5, 0xcc
_thunk:
    jmp _copy

    .p2align 4, 0xcc
    .globl _start
_start:
    .byte 0x68                          # push offset _key_text
    .long _key_text
    .byte 0x68                          # push offset _buffer
    .long _buffer
    call _thunk
    call _guarded
    call _ended
    call _keyed
    call _folded
    call _same
    add esp, 8
    ret

    .section .rdata,"dr"
    .p2align 2
_rest:
    .long _rest0, _rest1, _rest2, _rest3
_key_text:
    .asciz "key"

    .data
_key:
    .byte 0
    .p2align 2
_buffer:
    .zero 16
