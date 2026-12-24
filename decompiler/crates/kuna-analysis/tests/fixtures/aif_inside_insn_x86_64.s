# AIF must not state a function inside an instruction.
# Rebuild (LLVM 22.1.2 llvm-mc, LLD 21.1.8):
#   llvm-mc -triple=x86_64 -filetype=obj aif_inside_insn_x86_64.s -o a.o
#   ld.lld -static -z max-page-size=0x1000 -Ttext=0x401000 -e _start a.o -o a
#   llvm-strip --strip-all a -o aif_inside_insn_x86_64
# _start calls 24 functions that open with `push r15; push rbx`, the pair
# (PUSH, PUSH, 3 bytes) AIF's fingerprint histogram then holds 24 times.
# Nothing calls or points at `hidden`: it opens like musl's pthread_create,
# with the rare pair `push r15; pxor xmm0,xmm0`, and its `push r14` (41 56)
# at +0xb puts the byte 0x56 (`push rsi`) at the 4-aligned +0xc, where
# `56 41 55` reads as `push rsi; push r13`, the common pair. `found` is a
# second unreferenced function that opens with the common pair at an
# instruction boundary, so AIF states it.
    .text
    .globl _start
_start:
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23
    call f\n
    .endr
    xor %edi, %edi
    mov $60, %eax
    syscall
    ret

    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23
    .p2align 4
f\n:
    push %r15
    push %rbx
    mov $\n, %eax
    add %edi, %eax
    pop %rbx
    pop %r15
    ret
    .endr

    .p2align 5
hidden:
    push %r15
    pxor %xmm0, %xmm0
    mov $0x26, %eax
    push %r14
    push %r13
    push %r12
    push %rbp
    push %rbx
    sub $0xf8, %rsp
    mov %rdi, 0x10(%rsp)
    movaps %xmm0, 0x20(%rsp)
    add $0xf8, %rsp
    pop %rbx
    pop %rbp
    pop %r12
    pop %r13
    pop %r14
    pop %r15
    ret

    .p2align 4
found:
    push %r15
    push %rbx
    mov %edi, %eax
    imul %esi, %eax
    pop %rbx
    pop %r15
    ret
