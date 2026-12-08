# Labels inside x86-64 functions whose .eh_frame states the stack there.
# outer: .Lpush pushes an 8-argument call's stack arguments at the body's stack.
# shrink: .Lsave saves two registers after a shrink-wrapped early exit, at the
# entry's stack. tail: a function only a tail call (jumper) enters.
    .text
    .globl _start
    .type _start,@function
_start:
    .cfi_startproc
    xor %edi,%edi
    xor %esi,%esi
    call outer
    call shrink
    call jumper
    hlt
    .cfi_endproc
    .size _start,.-_start

    .globl f8
    .type f8,@function
f8:
    .cfi_startproc
    mov 8(%rsp),%rax
    add 16(%rsp),%rax
    ret
    .cfi_endproc
    .size f8,.-f8

    .globl use
    .type use,@function
use:
    .cfi_startproc
    mov %esi,(%rdi)
    ret
    .cfi_endproc
    .size use,.-use

    .globl outer
    .type outer,@function
outer:
    .cfi_startproc
    push %rbx
    .cfi_def_cfa_offset 16
    .cfi_offset %rbx,-16
    push %r12
    .cfi_def_cfa_offset 24
    .cfi_offset %r12,-24
    push %r13
    .cfi_def_cfa_offset 32
    .cfi_offset %r13,-32
    mov %rdi,%rbx
    mov %rsi,%r12
    test %edi,%edi
    jne .Lpush
    xor %eax,%eax
    pop %r13
    .cfi_remember_state
    .cfi_def_cfa_offset 24
    pop %r12
    .cfi_def_cfa_offset 16
    pop %rbx
    .cfi_def_cfa_offset 8
    ret
    .cfi_restore_state
.Lpush:
    push %rbx
    .cfi_def_cfa_offset 40
    push %r12
    .cfi_def_cfa_offset 48
    mov $1,%edi
    mov $2,%esi
    mov $3,%edx
    mov $4,%ecx
    mov $5,%r8d
    mov $6,%r9d
    call f8
    add $16,%rsp
    .cfi_def_cfa_offset 32
    sub $0x30,%rsp
    .cfi_def_cfa_offset 80
    lea 0x1f(%rsp),%rdi
    and $-16,%rdi
    movl $9,(%rdi)
    mov %ebx,%esi
    call use
    add $0x30,%rsp
    .cfi_def_cfa_offset 32
    pop %r13
    .cfi_def_cfa_offset 24
    pop %r12
    .cfi_def_cfa_offset 16
    pop %rbx
    .cfi_def_cfa_offset 8
    ret
    .cfi_endproc
    .size outer,.-outer

    .globl shrink
    .type shrink,@function
shrink:
    .cfi_startproc
    test %edi,%edi
    jne .Lsave
    xor %eax,%eax
    ret
.Lsave:
    push %rbx
    .cfi_def_cfa_offset 16
    .cfi_offset %rbx,-16
    push %r12
    .cfi_def_cfa_offset 24
    .cfi_offset %r12,-24
    mov %edi,%ebx
    sub $0x28,%rsp
    .cfi_def_cfa_offset 64
    lea 0x17(%rsp),%rdi
    and $-16,%rdi
    movl $3,(%rdi)
    mov %ebx,%esi
    call use
    add $0x28,%rsp
    .cfi_def_cfa_offset 24
    pop %r12
    .cfi_def_cfa_offset 16
    pop %rbx
    .cfi_def_cfa_offset 8
    mov $1,%eax
    ret
    .cfi_endproc
    .size shrink,.-shrink

    .globl jumper
    .type jumper,@function
jumper:
    .cfi_startproc
    jmp tail
    .cfi_endproc
    .size jumper,.-jumper

    .globl tail
    .type tail,@function
tail:
    .cfi_startproc
    push %rbx
    .cfi_def_cfa_offset 16
    .cfi_offset %rbx,-16
    push %r12
    .cfi_def_cfa_offset 24
    .cfi_offset %r12,-24
    sub $0x28,%rsp
    .cfi_def_cfa_offset 64
    lea 0x17(%rsp),%rdi
    and $-16,%rdi
    movl $4,(%rdi)
    xor %esi,%esi
    call use
    add $0x28,%rsp
    .cfi_def_cfa_offset 24
    pop %r12
    .cfi_def_cfa_offset 16
    pop %rbx
    .cfi_def_cfa_offset 8
    ret
    .cfi_endproc
    .size tail,.-tail
    .section .note.GNU-stack,"",@progbits
