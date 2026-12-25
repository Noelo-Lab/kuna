# What a case of an i386 switch branches to is not a function, and functions near
# one are. Rebuild, in this directory (zig 0.16.0, whose assembler is clang's):
#   zig cc -target x86-linux-musl -nostdlib -static -no-pie -s -o casecode_i386 casecode_i386.s
# _start calls 24 functions that open with `mov; add` (8 bytes), the pair the
# gap walk's fingerprint histogram then holds 24 times. Every label below that
# nothing calls and that opens with that pair is an entry the gap walk lists:
# - `case_branch` is reached only by a conditional jump of a case;
# - `named` is reached in the same way, and a word of data holds its address;
# - `tail_only` and `cond_tail` are functions that a case jumps to, with and
#   without a condition, after it has torn down the frame;
# - `after_exit` is a function behind the padding after a call that never returns;
# - `behind` is the same without padding, as code built for size has none;
# - `after_takes` is a function that a case of `takes` jumps to on a condition,
#   after its callee `takes8` took 8 argument bytes off. The return nearest to the
#   entry of `takes8` is not its own but that of `after_takes`, and takes none;
# - `op0` to `op2` are functions that `dispatch` tail-calls through a table and that
#   tail-call it again. Only `checks` leads to `dispatch`, by a tail call too, and
#   seen past its call that never returns, its stack frame seems to be open there.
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
    calll takes
    calll checks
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
    cmpl $3, %eax
    ja slots_done
    jmpl *slots_table(,%eax,4)
case_test:
    testb $0x40, %dl
    je case_branch
    testb $0x10, %dl
    je named
    movl %esi, %eax
    jmp slots_done
case_branch:
    pair 0x28, 0x24
    jmp slots_done
named:
    pair 0x24, 0x28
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
    .long case_test, case_tail, slots_done, case_exit

    .p2align 4, 0xcc
tail_only:
    pair 4, 8
    notl %eax
    retl
cond_tail:
    pair 4, 8
    negl %eax
    retl

    .p2align 4, 0xcc
exit:
    movl $1, %eax
    int $0x80
    retl
case_exit:
    calll exit
    .p2align 4, 0x90
after_exit:
    pair 4, 8
    decl %eax
    retl

    .p2align 4, 0xcc
takes:
    subl $0x20, %esp
    movl 0x24(%esp), %eax
    cmpl $2, %eax
    ja takes_done
    jmpl *takes_table(,%eax,4)
case_dies:
    calll exit
behind:
    pair 4, 8
    incl %eax
    retl
case_takes:
    pushl %eax
    pushl %eax
    calll takes8
    addl $0x20, %esp
    testl %eax, %eax
    je after_takes
    retl
takes_done:
    addl $0x20, %esp
    retl
    .p2align 2, 0xcc
takes_table:
    .long case_dies, case_takes, takes_done

    .p2align 4, 0xcc
takes8:
    movl 4(%esp), %eax
    testl %eax, %eax
    jne takes8_adds
    movl $1, %ecx
    jmp takes8_fails
takes8_adds:
    addl 8(%esp), %eax
    retl $8
takes8_fails:
    calll exit
after_takes:
    pair 4, 8
    shll $1, %eax
    retl

    .p2align 4, 0xcc
checks:
    subl $0xc, %esp
    movl 0x10(%esp), %eax
    testl %eax, %eax
    jne checked
    pushl $1
    calll exit
checked:
    addl $0xc, %esp
    jmp dispatch
    .p2align 4, 0xcc
dispatch:
    movl 4(%esp), %eax
    movl (%eax), %eax
    cmpl $2, %eax
    ja dispatch_done
    jmpl *dispatch_table(,%eax,4)
dispatch_done:
    retl
    .p2align 2, 0xcc
dispatch_table:
    .long op0, op1, op2
    .irp n, 0,1,2
    .p2align 4, 0xcc
op\n:
    pair 4, 8
    addl $4, 4(%esp)
    addl $\n, 8(%esp)
    jmp dispatch
    .endr

    .data
    .p2align 2
    .long named
