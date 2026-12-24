# The cases of an i386 switch are not functions, and functions near one are.
# Rebuild, in this directory (zig 0.16.0, whose assembler is clang's):
#   zig cc -target x86-linux-musl -nostdlib -static -no-pie -s -o casecode_i386 casecode_i386.s
# _start calls 24 functions that open with `mov; add` (8 bytes), the pair the
# gap walk's fingerprint histogram then holds 24 times. Every label below that
# nothing calls opens with that pair too, so the gap walk lists it:
# - `case_slot` and `case_byte0` are cases, named by a slot of their table;
# - `case_branch` is reached by a conditional jump of a case;
# - `tail_only` is a function that a case jumps to;
# - `cond_tail` is a function after padding that a case jumps to on a condition;
# - `both` is a function named by a table and by a word of data;
# - `h0` to `h2` are functions named only by the table `handlers` dispatches on.
    .macro pair a, b
    movl \a(%esp), %eax
    addl \b(%esp), %eax
    .endm
    .text
    .globl _start
_start:
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23
    calll f\n
    .endr
    calll slots
    calll bytes
    calll handlers
    movl $1, %eax
    int $0x80
    hlt
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23
    .p2align 4, 0xcc
f\n:
    pair 4, 8
    xorl $\n, %eax
    retl
    .endr

    .p2align 4, 0xcc
slots:
    subl $0x20, %esp
    movl 0x28(%esp), %edx
    movl 0x24(%esp), %eax
    decl %eax
    cmpl $4, %eax
    ja slots_done
    jmpl *slots_table(,%eax,4)
case_slot:
    pair 0x24, 0x28
    jmp slots_done
case_test:
    testb $0x40, %dl
    je case_branch
    movl %esi, %eax
    jmp slots_done
case_branch:
    pair 0x28, 0x24
    jmp slots_done
case_tail:
    addl $0x20, %esp
    testb $0x20, %dl
    je cond_tail
    jmp tail_only
slots_done:
    addl $0x20, %esp
    retl
    .p2align 2, 0xcc
slots_table:
    .long case_slot, case_test, case_tail, slots_done, both

    .p2align 4, 0xcc
bytes:
    subl $0x20, %esp
    movl 0x24(%esp), %eax
    cmpl $5, %eax
    ja bytes_done
    movzbl bytes_index(%eax), %eax
    jmpl *bytes_table(,%eax,4)
case_byte0:
    pair 0x24, 0x28
    jmp bytes_done
case_byte1:
    pair 0x28, 0x28
bytes_done:
    addl $0x20, %esp
    retl
    .p2align 2, 0xcc
bytes_table:
    .long case_byte0, case_byte1, bytes_done
bytes_index:
    .byte 0, 1, 2, 0, 1, 2

    .p2align 4, 0xcc
tail_only:
    pair 4, 8
    notl %eax
    retl
    .p2align 4, 0xcc
cond_tail:
    pair 4, 8
    negl %eax
    retl
    .p2align 4, 0xcc
both:
    pair 0x24, 0x28
    addl $0x20, %esp
    retl

    .p2align 4, 0xcc
handlers:
    movl 0xc(%esp), %eax
    cmpl $2, %eax
    ja handlers_done
    jmpl *handlers_table(,%eax,4)
handlers_done:
    retl
    .irp n, 0,1,2
    .p2align 4, 0xcc
h\n:
    pair 4, 8
    imull $\n, %eax, %eax
    retl
    .endr

    .section .rodata,"a"
    .p2align 2
handlers_table:
    .long h0, h1, h2
    .data
    .p2align 2
    .long both
