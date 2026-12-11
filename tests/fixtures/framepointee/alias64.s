# Windows x64, MSVC's vectorized-loop shape (after OpenSSL's
# chacha20_poly1305_tls_cipher):
#   void xorctr(void *ctx, unsigned char *out, const unsigned char *in, size_t len)
# ctr is a frame buffer of 24 dwords that keystream() fills. Before the
# four-byte loop the code checks that out overlaps neither ctr nor in, and
# falls back to a byte loop when it does.
# Build: as --64 -o alias64.o alias64.s && objcopy -O binary --only-section=.text alias64.o alias64.bin
# The stage test kuna-framepointee-alias64.xml loads alias64.bin at 0x140001000
# (xorctr 0x140001000, keystream 0x1400010a0).
    .intel_syntax noprefix
    .text
    .globl xorctr
xorctr:
    push rbx
    push rsi
    push rdi
    sub rsp, 0x80
    mov rbx, rdx
    mov rsi, r8
    mov rdi, r9
    xor eax, eax
.Lfill:
    mov dword ptr [rsp+rax*4+0x20], eax
    inc eax
    cmp eax, 24
    jne .Lfill
    lea rdx, [rsp+0x20]
    call keystream
    test rdi, rdi
    je .Ldone
    lea rax, [rbx+rdi-1]
    lea rcx, [rsp+0x20]
    lea rdx, [rcx+rdi-1]
    cmp rax, rcx
    jb .Lnoalias
    cmp rdx, rbx
    jb .Lnoalias
    jmp .Lbytes
.Lnoalias:
    lea r8, [rsi+rdi-1]
    cmp rax, rsi
    jb .Lwide
    cmp r8, rbx
    jae .Lbytes
.Lwide:
    xor ecx, ecx
    mov r9, rdi
    and r9, -4
    je .Lbytes
.Lwloop:
    mov eax, dword ptr [rsi+rcx]
    xor eax, dword ptr [rsp+rcx+0x20]
    mov dword ptr [rbx+rcx], eax
    add rcx, 4
    cmp rcx, r9
    jb .Lwloop
    jmp .Ltail
.Lbytes:
    xor ecx, ecx
.Ltail:
    cmp rcx, rdi
    jae .Ldone
.Lbloop:
    movzx eax, byte ptr [rsi+rcx]
    xor al, byte ptr [rsp+rcx+0x20]
    mov byte ptr [rbx+rcx], al
    inc rcx
    cmp rcx, rdi
    jb .Lbloop
.Ldone:
    add rsp, 0x80
    pop rdi
    pop rsi
    pop rbx
    ret
    .p2align 4
keystream:
    mov dword ptr [rdx], ecx
    ret
