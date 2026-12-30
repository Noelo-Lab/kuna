# kuna fixture: functions that do what a C string or memory routine does on short
# calls and are not that routine, and two copies and a strnlen that are routines.
#   start   (0x10001000): calls each.
#   capped  (0x10001040): strcpy that stops after 0x1fff bytes; the stop leaves the loop
#                         where the terminator does.
#   words   (0x10001080): strlen that counts in 16 bits.
#   moded   (0x100010a0): memset that xors the byte with 0x20 when the variable `mode`
#                         (0 in the file) is 0x4d2; the compare comes four instructions
#                         after the read and has no branch.
#   folding (0x10001100): strcmp that folds case when the variable `fold` (0 in the
#                         file) is set.
#   latin   (0x10001140): wcscmp that takes the Latin-1 capitals 0xc0-0xde (not 0xd7)
#                         for their small letters.
#   x87     (0x100011c0): wcscpy that, when the variable `fpu` (0 in the file) is set,
#                         runs fld1 and then copies every unit xored with 1.
#   moving  (0x10001210): memmove: it copies backwards when the destination is above
#                         the source.
#   forward (0x10001240): copies forwards whatever the areas: memcpy.
#   more    (0x10001260): calls the three below.
#   isainit (0x10001280): runs cpuid and keeps what it found in the variable `isa`.
#   vexmode (0x100012b0): wcslen that, when the variable `vex` (0 in the file) is set,
#                         runs vpxor and then counts bytes.
#   vexisa  (0x100012e0): strnlen that runs vpxor first when `isa` is 5 or more: its
#                         vector path is the runtime's kind, chosen by what cpuid found.
#
# Build (clang 21.1.8, LLD 21.1.8; /Brepro makes it byte-reproducible):
#   clang --target=i686-pc-windows-msvc -c crtbehave_near_pe_i386.s -o n.obj
#   lld-link /nologo /entry:start /subsystem:console /nodefaultlib /base:0x10000000 \
#     /fixed /safeseh:no /opt:noref /Brepro /out:crtbehave_near_pe_i386.exe n.obj
    .intel_syntax noprefix
    .text
    .globl _start
_start:
    push 16
    .byte 0x68                          # push offset _text
    .long _text
    .byte 0x68                          # push offset _buffer
    .long _buffer
    call _capped
    call _words
    call _moded
    call _folding
    call _latin
    call _x87
    call _moving
    call _forward
    call _more
    add esp, 12
    ret

    .p2align 6, 0xcc
_capped:
    push ebx
    mov edx, dword ptr [esp + 8]
    mov ecx, dword ptr [esp + 12]
    xor eax, eax
1:
    mov bl, byte ptr [ecx + eax]
    test bl, bl
    je 2f
    mov byte ptr [edx + eax], bl
    inc eax
    cmp eax, 0x1fff
    jne 1b
2:
    mov byte ptr [edx + eax], 0
    mov eax, edx
    pop ebx
    ret

    .p2align 5, 0xcc
_words:
    mov ecx, dword ptr [esp + 4]
    xor edx, edx
1:
    movzx eax, dx
    inc edx
    cmp byte ptr [ecx + eax], 0
    jne 1b
    ret

    .p2align 4, 0xcc
_moded:
    push edi
    mov eax, dword ptr [_mode]
    mov edi, dword ptr [esp + 8]
    mov edx, dword ptr [esp + 12]
    mov ecx, dword ptr [esp + 16]
    cmp eax, 0x4d2
    sete dh
    shl dh, 5
    xor dl, dh
    mov eax, edi
1:
    test ecx, ecx
    je 2f
    mov byte ptr [edi], dl
    inc edi
    dec ecx
    jmp 1b
2:
    pop edi
    ret

    .p2align 6, 0xcc
_folding:
    push esi
    push edi
    mov esi, dword ptr [esp + 12]
    mov edi, dword ptr [esp + 16]
1:
    movzx eax, byte ptr [esi]
    movzx edx, byte ptr [edi]
    cmp dword ptr [_fold], 0
    je 3f
    lea ecx, [eax - 0x41]
    cmp ecx, 25
    ja 2f
    add eax, 0x20
2:
    lea ecx, [edx - 0x41]
    cmp ecx, 25
    ja 3f
    add edx, 0x20
3:
    cmp eax, edx
    jne 4f
    inc esi
    inc edi
    test eax, eax
    jne 1b
4:
    sub eax, edx
    pop edi
    pop esi
    ret

    .p2align 6, 0xcc
_latin:
    push esi
    push edi
    mov esi, dword ptr [esp + 12]
    mov edi, dword ptr [esp + 16]
1:
    movzx eax, word ptr [esi]
    movzx edx, word ptr [edi]
    lea ecx, [eax - 0xc0]
    cmp ecx, 0x1e
    ja 2f
    cmp eax, 0xd7
    je 2f
    add eax, 0x20
2:
    lea ecx, [edx - 0xc0]
    cmp ecx, 0x1e
    ja 3f
    cmp edx, 0xd7
    je 3f
    add edx, 0x20
3:
    cmp eax, edx
    jne 4f
    add esi, 2
    add edi, 2
    test eax, eax
    jne 1b
4:
    sub eax, edx
    pop edi
    pop esi
    ret

    .p2align 6, 0xcc
_x87:
    mov edx, dword ptr [esp + 4]
    mov ecx, dword ptr [esp + 8]
    mov eax, edx
    cmp dword ptr [_fpu], 0
    jne 3f
1:
    mov dx, word ptr [ecx]
    mov word ptr [eax], dx
    add ecx, 2
    add eax, 2
    test dx, dx
    jne 1b
    mov eax, dword ptr [esp + 4]
    ret
3:
    fld1
    fstp st(0)
2:
    mov dx, word ptr [ecx]
    xor dx, 1
    mov word ptr [eax], dx
    add ecx, 2
    add eax, 2
    cmp dx, 1
    jne 2b
    mov eax, dword ptr [esp + 4]
    ret

    .p2align 4, 0xcc
_moving:
    push esi
    push edi
    mov edi, dword ptr [esp + 12]
    mov esi, dword ptr [esp + 16]
    mov ecx, dword ptr [esp + 20]
    mov eax, edi
    cmp edi, esi
    jbe 1f
    lea esi, [esi + ecx - 1]
    lea edi, [edi + ecx - 1]
    std
    rep movsb byte ptr es:[edi], byte ptr [esi]
    cld
    jmp 2f
1:
    rep movsb byte ptr es:[edi], byte ptr [esi]
2:
    pop edi
    pop esi
    ret

    .p2align 4, 0xcc
_forward:
    push esi
    push edi
    mov edi, dword ptr [esp + 12]
    mov esi, dword ptr [esp + 16]
    mov ecx, dword ptr [esp + 20]
    mov eax, edi
    rep movsb byte ptr es:[edi], byte ptr [esi]
    pop edi
    pop esi
    ret

    .p2align 4, 0xcc
_more:
    call _isainit
    push 16
    .byte 0x68                          # push offset _text
    .long _text
    .byte 0x68                          # push offset _buffer
    .long _buffer
    call _vexmode
    call _vexisa
    add esp, 12
    ret

    .p2align 4, 0xcc
_isainit:
    push ebx
    mov eax, 7
    xor ecx, ecx
    cpuid
    mov eax, 1
    bt ebx, 5
    jae 1f
    mov eax, 5
1:
    mov dword ptr [_isa], eax
    pop ebx
    ret

    .p2align 4, 0xcc
_vexmode:
    mov ecx, dword ptr [esp + 4]
    mov eax, ecx
    cmp dword ptr [_vex], 0
    jne 3f
1:
    cmp word ptr [eax], 0
    je 2f
    add eax, 2
    jmp 1b
2:
    sub eax, ecx
    shr eax, 1
    ret
3:
    vpxor xmm0, xmm0, xmm0
4:
    cmp byte ptr [eax], 0
    je 5f
    inc eax
    jmp 4b
5:
    sub eax, ecx
    ret

    .p2align 4, 0xcc
_vexisa:
    mov ecx, dword ptr [esp + 4]
    mov edx, dword ptr [esp + 8]
    xor eax, eax
    cmp dword ptr [_isa], 5
    jge 3f
1:
    cmp eax, edx
    je 2f
    cmp byte ptr [ecx + eax], 0
    je 2f
    inc eax
    jmp 1b
2:
    ret
3:
    vpxor xmm0, xmm0, xmm0
4:
    cmp eax, edx
    je 5f
    cmp byte ptr [ecx + eax], 0
    je 5f
    inc eax
    jmp 4b
5:
    ret

    .section .rdata,"dr"
_text:
    .asciz "text"

    .data
    .p2align 2
_mode:
    .long 0
_fold:
    .long 0
_fpu:
    .long 0
_buffer:
    .zero 16
_vex:
    .long 0
_isa:
    .long 0
