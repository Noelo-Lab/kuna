# A function whose only way on is an endless loop does not return, and neither
# does a function whose every path ends in a call to one.
# Rebuild (LLVM 22.1.2 llvm-mc, LLD 21.1.8):
#   llvm-mc -triple=x86_64 -filetype=obj noreturn_loop_x86_64.s -o n.o
#   ld.lld -static -z max-page-size=0x1000 -Ttext=0x401000 -e _start n.o -o noreturn_loop_x86_64
# No name here is on a no-return list. spin_exit is musl's _Exit: exit_group,
# then exit for ever. wrap_exit is musl's exit: two returning helpers, then
# spin_exit. caller_a and caller_b end in a call to wrap_exit, padding follows.
# The controls each have a caller with code after the call: halt_wait waits for
# an interrupt and returns, loop_exit leaves its loop for a return, loop_tail
# leaves it by a conditional tail call to a returning function, loop_jump loops
# through an unresolved indirect jump, and trap is a ud2.
    .text
    .globl _start
    .type _start, @function
_start:
    call caller_a
    call caller_b
    call use_wait
    call use_loop_exit
    call use_loop_tail
    call use_loop_jump
    call use_trap
    ret

    .p2align 4
    .globl spin_exit
    .type spin_exit, @function
spin_exit:
    movslq %edi, %rdi
    mov $0xe7, %eax
    syscall
    mov $0x3c, %edx
1:  mov %rdx, %rax
    syscall
    jmp 1b

    .p2align 4
    .globl wrap_exit
    .type wrap_exit, @function
wrap_exit:
    push %rbx
    mov %edi, %ebx
    call flush_all
    call close_all
    mov %ebx, %edi
    call spin_exit

    .p2align 4
    .globl flush_all
    .type flush_all, @function
flush_all:
    addl $1, counter(%rip)
    ret

    .p2align 4
    .globl close_all
    .type close_all, @function
close_all:
    subl $1, counter(%rip)
    ret

    .p2align 4
    .globl caller_a
    .type caller_a, @function
caller_a:
    test %edi, %edi
    jne 1f
    mov $7, %eax
    ret
1:  mov $1, %edi
    call wrap_exit

    .p2align 4
    .globl caller_b
    .type caller_b, @function
caller_b:
    push %rax
    call flush_all
    mov $2, %edi
    call wrap_exit

    .p2align 4
    .globl halt_wait
    .type halt_wait, @function
halt_wait:
    hlt
    ret

    .p2align 4
    .globl use_wait
    .type use_wait, @function
use_wait:
    push %rax
    call halt_wait
    mov $3, %eax
    pop %rcx
    ret

    .p2align 4
    .globl loop_exit
    .type loop_exit, @function
loop_exit:
1:  mov counter(%rip), %eax
    cmp $10, %eax
    je 2f
    syscall
    jmp 1b
2:  ret

    .p2align 4
    .globl use_loop_exit
    .type use_loop_exit, @function
use_loop_exit:
    push %rax
    call loop_exit
    mov $4, %eax
    pop %rcx
    ret

    .p2align 4
    .globl loop_tail
    .type loop_tail, @function
loop_tail:
1:  mov counter(%rip), %eax
    test %eax, %eax
    jne flush_all
    syscall
    jmp 1b

    .p2align 4
    .globl use_loop_tail
    .type use_loop_tail, @function
use_loop_tail:
    push %rax
    call loop_tail
    mov $5, %eax
    pop %rcx
    ret

    .p2align 4
    .globl loop_jump
    .type loop_jump, @function
loop_jump:
    lea 1f(%rip), %rcx
1:  syscall
    jmp *%rcx

    .p2align 4
    .globl use_loop_jump
    .type use_loop_jump, @function
use_loop_jump:
    push %rax
    call loop_jump
    mov $6, %eax
    pop %rcx
    ret

    .p2align 4
    .globl trap
    .type trap, @function
trap:
    ud2

    .p2align 4
    .globl use_trap
    .type use_trap, @function
use_trap:
    push %rax
    call trap
    mov $8, %eax
    pop %rcx
    ret

    .bss
    .p2align 2
counter:
    .long 0
