# entrycalls_pe_x86_64.exe: a console program that calls its own `main` again, for
# `entrymainproto`. `start` passes it three arguments; `main` starts it over with
# none, through the jump thunk of an incremental link, after `say` was given two.
# `wmain` hands argc and argv on to `say` and then puts a pointer in the register
# argc arrived in, so that register is read whole. `restart` ends in a jump to
# `main` after another call, and nothing reads what it hands back.
#
#   x86_64-w64-mingw32-gcc -c -o u.o entrycalls_pe_x86_64.s
#   x86_64-w64-mingw32-ld --subsystem console -e start --no-insert-timestamp \
#     -o entrycalls_pe_x86_64.exe u.o

    .text
    .macro function name
    .globl \name
    .def \name; .scl 2; .type 32; .endef
    .endm
    function start
    function main
    function wmain
    function say
    function bump
    function restart
    function fetch
start:
    subq $0x28, %rsp
    movq argv(%rip), %r8
    movq argv(%rip), %rdx
    movl argc(%rip), %ecx
    call Lmain
    movl %eax, status(%rip)
    movq argv(%rip), %r8
    movq argv(%rip), %rdx
    movl argc(%rip), %ecx
    call wmain
    movl %eax, status(%rip)
    call restart
    addq $0x28, %rsp
    ret
    .balign 16
restart:
    subq $0x28, %rsp
    call fetch
    movq %rax, %r8
    movq argv(%rip), %rdx
    movl argc(%rip), %ecx
    addq $0x28, %rsp
    jmp main
    .balign 16
fetch:
    leaq argv(%rip), %rax
    ret
    .balign 16
Lmain: jmp main
    .balign 16
main:
    subq $0x28, %rsp
    cmpl $2, %ecx
    jl 1f
    xorl %eax, %eax
    addq $0x28, %rsp
    ret
1:  leaq again(%rip), %rdx
    movl $7, %ecx
    call say
    call Lmain
    addl $1, %eax
    addq $0x28, %rsp
    ret
    .balign 16
wmain:
    pushq %rbx
    subq $0x20, %rsp
    call say
    movl %eax, %ebx
    leaq status(%rip), %rcx
    call bump
    movl %ebx, %eax
    addq $0x20, %rsp
    popq %rbx
    ret
    .balign 16
say:
    addl %ecx, status(%rip)
    movq (%rdx), %rax
    movsbl (%rax), %eax
    ret
    .balign 16
bump:
    addl $2, (%rcx)
    ret

    .data
argc:   .long 1
status: .long 0
argv:   .quad argv
again:  .quad argv
