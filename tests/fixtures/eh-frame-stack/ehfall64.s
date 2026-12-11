# Labels where x86-64 .eh_frame states no stack-pointer offset the rule may
# read. _start: .Lstart is inside the image entry's FDE, which the kernel
# enters without a call. deep: .Ldeep follows five nested remember_state,
# which gimli does not evaluate. fp: .Lfp is where the frame address is rbp's.
    .text
    .globl _start
_start:
    .cfi_startproc
    xor %edi,%edi
    call deep
    call fp
    push %rbx
    .cfi_def_cfa_offset 16
    push %r12
    .cfi_def_cfa_offset 24
    push %r13
    .cfi_def_cfa_offset 32
    jmp .Lstart
.Lstart:
    push %rbx
    push %r12
    sub $0x28,%rsp
    lea 0x17(%rsp),%rdi
    and $-16,%rdi
    movl $9,(%rdi)
    xor %esi,%esi
    call use
    mov $60,%eax
    xor %edi,%edi
    syscall
    hlt
    .cfi_endproc

use:
    .cfi_startproc
    mov %esi,(%rdi)
    ret
    .cfi_endproc

deep:
    .cfi_startproc
    test %edi,%edi
    .cfi_remember_state
    je .Lx1
    .cfi_remember_state
    js .Lx1
    .cfi_remember_state
    jp .Lx1
    .cfi_remember_state
    jo .Lx1
    .cfi_remember_state
    jne .Ldeep
.Lx1:
    xor %eax,%eax
    ret
.Ldeep:
    push %rbx
    .cfi_def_cfa_offset 16
    push %r12
    .cfi_def_cfa_offset 24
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

fp:
    .cfi_startproc
    push %rbp
    .cfi_def_cfa_offset 16
    .cfi_offset %rbp,-16
    mov %rsp,%rbp
    .cfi_def_cfa_register %rbp
    sub $8,%rsp
    test %edi,%edi
    jne .Lfp
    add $8,%rsp
    pop %rbp
    .cfi_remember_state
    .cfi_def_cfa %rsp,8
    ret
    .cfi_restore_state
.Lfp:
    push %rbx
    push %r12
    mov %edi,%ebx
    sub $0x28,%rsp
    lea 0x17(%rsp),%rdi
    and $-16,%rdi
    movl $5,(%rdi)
    mov %ebx,%esi
    call use
    add $0x28,%rsp
    pop %r12
    pop %rbx
    add $8,%rsp
    pop %rbp
    .cfi_def_cfa %rsp,8
    ret
    .cfi_endproc
    .section .note.GNU-stack,"",@progbits
