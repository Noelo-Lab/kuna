# kuna fixture: C string and memory routines of the program's own writing, with no
# symbols, that use what the x64 runtime's use.
#   work    (0x140001000): `const char *Work(char *d, const char *s, unsigned n)`:
#                       fill(d, 0, 64), blocks(d, s, n), then
#                       `return find(d, s[skip(s, set)])`.
#   find    (0x140001050): strchr, 16 bytes at a time (PSHUFLW, PMOVMSKB).
#   skip    (0x1400010c0): strcspn with a 32-byte bitmap on the stack, the /GS
#                       cookie and a call of the check.
#   fill    (0x140001150): memset, by `rep stosb` if the global `mode` has bit 1,
#                       else by bytes.
#   blocks  (0x140001180): memmove, copying down or up by bytes.
#   scaled  (0x1400011b0): fill, but it writes each byte times the global `scale`,
#                       which is 1 in the file.
#   __security_check_cookie (0x1400011e0), and the handler it jumps to
#           (0x140001200), which loops.
#   start   (0x140001210): calls work and scaled.
#
# Build (clang 21.0.0, LLD 21.0.0; /Brepro makes it byte-reproducible):
#   clang --target=x86_64-pc-windows-msvc -c crtbehave_pe_x64.s -o c.obj
#   lld-link /nologo /entry:start /subsystem:console /nodefaultlib \
#     /base:0x140000000 /fixed /opt:noref /Brepro /out:crtbehave_pe_x64.exe c.obj
    .intel_syntax noprefix
    .text
work:
    push rbx
    push rsi
    push rdi
    sub rsp, 0x20
    mov rbx, rcx
    mov rsi, rdx
    mov edi, r8d
    xor edx, edx
    mov r8d, 64
    call fill
    mov r8d, edi
    mov rdx, rsi
    mov rcx, rbx
    call blocks
    lea rdx, [rip + set]
    mov rcx, rsi
    call skip
    movsx edx, byte ptr [rsi + rax]
    mov rcx, rbx
    call find
    add rsp, 0x20
    pop rdi
    pop rsi
    pop rbx
    ret

    .p2align 4, 0xcc
find:
    movzx eax, dl
    mov r8, rcx
    mov r10d, eax
    and r8, -16
    shl r10d, 8
    and ecx, 15
    or r10d, eax
    mov eax, -1
    shl eax, cl
    movd xmm0, r10d
    pshuflw xmm1, xmm0, 0
    pshufd xmm2, xmm1, 0
1:
    pxor xmm0, xmm0
    movdqa xmm1, xmm2
    pcmpeqb xmm0, xmmword ptr [r8]
    pcmpeqb xmm1, xmmword ptr [r8]
    por xmm1, xmm0
    pmovmskb edx, xmm1
    and edx, eax
    jnz 2f
    mov eax, -1
    add r8, 16
    jmp 1b
2:
    bsf edx, edx
    xor eax, eax
    add rdx, r8
    cmp byte ptr [rdx], r10b
    cmovz rax, rdx
    ret

    .p2align 4, 0xcc
skip:
    sub rsp, 0x48
    mov rax, qword ptr [rip + __security_cookie]
    xor rax, rsp
    mov qword ptr [rsp + 0x38], rax
    pxor xmm0, xmm0
    movdqu xmmword ptr [rsp + 0x10], xmm0
    movdqu xmmword ptr [rsp + 0x20], xmm0
1:
    movzx eax, byte ptr [rdx]
    mov r8d, eax
    shr r8d, 3
    mov r9d, eax
    and r9d, 7
    movzx r10d, byte ptr [rsp + r8 + 0x10]
    bts r10d, r9d
    mov byte ptr [rsp + r8 + 0x10], r10b
    inc rdx
    test eax, eax
    jnz 1b
    mov r11, -1
2:
    inc r11
    movzx eax, byte ptr [rcx + r11]
    mov r8d, eax
    shr r8d, 3
    and eax, 7
    movzx r10d, byte ptr [rsp + r8 + 0x10]
    bt r10d, eax
    jnc 2b
    mov rax, r11
    mov rcx, qword ptr [rsp + 0x38]
    xor rcx, rsp
    call __security_check_cookie
    add rsp, 0x48
    ret

    .p2align 4, 0xcc
fill:
    mov r9, rcx
    movzx eax, dl
    test byte ptr [rip + mode], 2
    jz 1f
    push rdi
    mov rdi, rcx
    mov rcx, r8
    rep stosb
    pop rdi
    mov rax, r9
    ret
1:
    test r8, r8
    jz 3f
2:
    mov byte ptr [rcx], al
    inc rcx
    dec r8
    jnz 2b
3:
    mov rax, r9
    ret

    .p2align 4, 0xcc
blocks:
    mov rax, rcx
    cmp rcx, rdx
    ja 2f
    sub rdx, rcx
1:
    sub r8, 1
    jb 3f
    mov r9b, byte ptr [rcx + rdx]
    mov byte ptr [rcx], r9b
    inc rcx
    jmp 1b
2:
    sub r8, 1
    jb 3f
    mov r9b, byte ptr [rdx + r8]
    mov byte ptr [rcx + r8], r9b
    jmp 2b
3:
    ret

    .p2align 4, 0xcc
scaled:
    mov r9, rcx
    mov eax, edx
    mul byte ptr [rip + scale]
    test r8, r8
    jz 2f
1:
    mov byte ptr [rcx], al
    inc rcx
    dec r8
    jnz 1b
2:
    mov rax, r9
    ret

    .p2align 5, 0xcc
__security_check_cookie:
    .byte 0x48, 0x3b, 0x0d              # cmp rcx, [rip + cookie]
    .long __security_cookie - . - 4
    jne 2f
    rol rcx, 16
    test cx, 0xffff
    jne 1f
    ret
1:
    ror rcx, 16
2:
    .byte 0xe9                          # jmp failed
    .long failed - . - 4

    .p2align 5, 0xcc
failed:
    mov qword ptr [rip + failure], rcx
1:
    jmp 1b

    .p2align 4, 0xcc
    .globl start
start:
    sub rsp, 0x28
    mov r8d, 4
    lea rdx, [rip + set]
    lea rcx, [rip + buffer]
    call work
    mov r8d, 4
    mov edx, 1
    lea rcx, [rip + buffer]
    call scaled
    add rsp, 0x28
    ret

    .section .rdata,"dr"
set:
    .asciz " ,;"
    .globl _load_config_used
    .p2align 3
_load_config_used:
    .long 0x70
    .zero 0x54
    .quad __security_cookie
    .zero 0x10

    .data
    .p2align 3
__security_cookie:
    .quad 0x00002b992ddfa232
failure:
    .quad 0
mode:
    .long 0
scale:
    .long 1
buffer:
    .zero 64
