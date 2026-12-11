# Labels inside i386 functions whose .eh_frame states the stack there.
# h: .Lframe opens a frame one push and a pad below the entry, at the body's
# stack. shrink: .Lsave opens a frame after a shrink-wrapped early exit, at the
# entry's stack.
    .text
    .globl _start
    .type _start,@function
_start:
    .cfi_startproc
    push $0
    .cfi_adjust_cfa_offset 4
    call h
    call shrink
    hlt
    .cfi_endproc
    .size _start,.-_start

    .globl use
    .type use,@function
use:
    .cfi_startproc
    mov 4(%esp),%eax
    mov 8(%esp),%ecx
    mov %ecx,(%eax)
    ret
    .cfi_endproc
    .size use,.-use

    .globl h
    .type h,@function
h:
    .cfi_startproc
    push %ebx
    .cfi_def_cfa_offset 8
    .cfi_offset %ebx,-8
    sub $8,%esp
    .cfi_def_cfa_offset 16
    mov 0x10(%esp),%ebx
    test %ebx,%ebx
    jne .Lframe
    xor %eax,%eax
    add $8,%esp
    .cfi_remember_state
    .cfi_def_cfa_offset 8
    pop %ebx
    .cfi_def_cfa_offset 4
    ret
    .cfi_restore_state
.Lframe:
    push %ebp
    .cfi_def_cfa_offset 20
    .cfi_offset %ebp,-20
    mov %esp,%ebp
    .cfi_def_cfa_register %ebp
    sub $0x20,%esp
    lea 0x17(%esp),%eax
    and $-16,%eax
    movl $5,(%eax)
    sub $8,%esp
    push %ebx
    push %eax
    call use
    leave
    .cfi_def_cfa %esp,16
    add $8,%esp
    .cfi_def_cfa_offset 8
    pop %ebx
    .cfi_def_cfa_offset 4
    ret
    .cfi_endproc
    .size h,.-h

    .globl shrink
    .type shrink,@function
shrink:
    .cfi_startproc
    mov 4(%esp),%eax
    test %eax,%eax
    jne .Lsave
    ret
.Lsave:
    push %ebp
    .cfi_def_cfa_offset 8
    .cfi_offset %ebp,-8
    mov %esp,%ebp
    .cfi_def_cfa_register %ebp
    push %ebx
    .cfi_offset %ebx,-12
    sub $0x24,%esp
    mov %eax,%ebx
    lea 0x17(%esp),%eax
    and $-16,%eax
    movl $3,(%eax)
    sub $8,%esp
    push %ebx
    push %eax
    call use
    mov -4(%ebp),%ebx
    leave
    .cfi_def_cfa %esp,4
    mov $1,%eax
    ret
    .cfi_endproc
    .size shrink,.-shrink
    .section .note.GNU-stack,"",@progbits
