# A call whose callee does not come back to it proves nothing about the code
# after it: a retpoline's endless loop after its call never runs.
# Rebuild (LLVM llvm-mc and ld.lld):
#   llvm-mc -triple=x86_64 -filetype=obj retpoline_x86_64.s -o r.o
#   ld.lld -static -z max-page-size=0x1000 -Ttext=0x401000 -e _start r.o -o retpoline_x86_64
# thunk_store is the thunk of clang -mretpoline and gcc -mindirect-branch=thunk:
# its callee writes the target over its return address. thunk_drop is gcc's thunk
# for a target its caller pushed: the callee drops its return address and returns
# through the word above it. thunk_jump drops it and jumps. Each has a caller with
# code after the call, and mixed reaches one beside a path that ends for good.
# The controls loop after a call that does come back, so they never return and
# their callers end at the call: spin_after_helper, spin_after_pc, whose callee
# reads its return address, spin_after_rewrite, whose callee writes the same value
# over it, and spin_after_carry, whose callee pops it and jumps back through the
# register on both ways of a branch.
    .text
    .globl _start
    .type _start, @function
_start:
    lea target(%rip), %r11
    call use_store
    call use_drop
    call use_jump
    call use_mixed
    call use_spin_helper
    call use_spin_pc
    call use_spin_rewrite
    call use_spin_carry
    ret

    .macro thunk name
    .p2align 4
    .globl \name
    .type \name, @function
\name:
    call 2f
1:  pause
    lfence
    jmp 1b
    .p2align 4
2:
    .endm

    thunk thunk_store
    mov %r11, (%rsp)
    ret

    thunk thunk_drop
    lea 8(%rsp), %rsp
    ret

    thunk thunk_jump
    add $8, %rsp
    jmp *%r11

    .p2align 4
    .globl target
    .type target, @function
target:
    lea 1(%rdi), %eax
    ret

    .p2align 4
    .globl use_store
    .type use_store, @function
use_store:
    call thunk_store
    movl $11, seen(%rip)
    ret

    .p2align 4
    .globl push_drop
    .type push_drop, @function
push_drop:
    push %r11
    jmp thunk_drop

    .p2align 4
    .globl use_drop
    .type use_drop, @function
use_drop:
    call push_drop
    movl $12, seen(%rip)
    ret

    .p2align 4
    .globl use_jump
    .type use_jump, @function
use_jump:
    call thunk_jump
    movl $13, seen(%rip)
    ret

    .p2align 4
    .globl mixed
    .type mixed, @function
mixed:
    test %edi, %edi
    jne 3f
    call 2f
1:  pause
    lfence
    jmp 1b
3:  call spin_after_helper
    .p2align 4
2:  mov %r11, (%rsp)
    ret

    .p2align 4
    .globl use_mixed
    .type use_mixed, @function
use_mixed:
    call mixed
    movl $14, seen(%rip)
    ret

    .p2align 4
    .globl helper
    .type helper, @function
helper:
    push %rbx
    mov %edi, %ebx
    movl %ebx, seen(%rip)
    pop %rbx
    ret

    .p2align 4
    .globl spin_after_helper
    .type spin_after_helper, @function
spin_after_helper:
    call helper
1:  pause
    lfence
    jmp 1b

    .p2align 4
    .globl use_spin_helper
    .type use_spin_helper, @function
use_spin_helper:
    call spin_after_helper
    movl $15, seen(%rip)
    ret

    .p2align 4
    .globl read_pc
    .type read_pc, @function
read_pc:
    mov (%rsp), %rax
    ret

    .p2align 4
    .globl spin_after_pc
    .type spin_after_pc, @function
spin_after_pc:
    call read_pc
1:  pause
    lfence
    jmp 1b

    .p2align 4
    .globl use_spin_pc
    .type use_spin_pc, @function
use_spin_pc:
    call spin_after_pc
    movl $16, seen(%rip)
    ret

    .p2align 4
    .globl rewrite_pc
    .type rewrite_pc, @function
rewrite_pc:
    orq $0, (%rsp)
    ret

    .p2align 4
    .globl spin_after_rewrite
    .type spin_after_rewrite, @function
spin_after_rewrite:
    call rewrite_pc
1:  pause
    lfence
    jmp 1b

    .p2align 4
    .globl use_spin_rewrite
    .type use_spin_rewrite, @function
use_spin_rewrite:
    call spin_after_rewrite
    movl $17, seen(%rip)
    ret

    .p2align 4
    .globl carry_pc
    .type carry_pc, @function
carry_pc:
    pop %rcx
    test %edi, %edi
    je 1f
    jmp *%rcx
1:  lea 1(%rdi), %eax
    jmp *%rcx

    .p2align 4
    .globl spin_after_carry
    .type spin_after_carry, @function
spin_after_carry:
    call carry_pc
1:  pause
    lfence
    jmp 1b

    .p2align 4
    .globl use_spin_carry
    .type use_spin_carry, @function
use_spin_carry:
    call spin_after_carry
    movl $18, seen(%rip)
    ret

    .bss
    .globl seen
    .type seen, @object
    .size seen, 4
seen:
    .long 0
