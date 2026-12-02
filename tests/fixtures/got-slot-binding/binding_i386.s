/* i386 PIC reaches each GOT slot from the GOT base register, never by an absolute address. */
.text
.macro gotbase
    call 1f
1:  popl %ebx
    addl $_GLOBAL_OFFSET_TABLE_+[.-1b], %ebx
.endm

.globl check
.type check,@function
check:
    pushl %ebx
    gotbase
    movl 8(%esp), %eax
    testl %eax, %eax
    js 2f
    incl %eax
    popl %ebx
    ret
2:  subl $12, %esp
    pushl $5
    call *exit@GOT(%ebx)
.size check,.-check

.globl first_env
.type first_env,@function
first_env:
    pushl %ebx
    gotbase
    movl environ@GOT(%ebx), %eax
    movl (%eax), %eax
    movl (%eax), %eax
    popl %ebx
    ret
.size first_env,.-first_env
.section .note.GNU-stack,"",@progbits
