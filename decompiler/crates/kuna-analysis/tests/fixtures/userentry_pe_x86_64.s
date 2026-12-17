# userentry_pe_x86_64.exe: a console program whose symbol table names `main`,
# `wmain` and `WinMain`, for `entrymainproto`. `main` calls `probe` with its own
# arguments still in their registers; `probe` does not read them, but it may jump
# through a pointer, so its body leaves the question open. `bump` then takes a
# pointer in the register argc arrived in. `wmain` hands argc and argv on
# untouched to `count`, which reads them. `WinMain` stores hInstance in a zeroed
# record of nine pointers and passes the record's address to `bump`.
#
#   x86_64-w64-mingw32-gcc -c -o u.o userentry_pe_x86_64.s
#   x86_64-w64-mingw32-ld --subsystem console -e start --no-insert-timestamp \
#     -o userentry_pe_x86_64.exe u.o

    .text
    .macro function name
    .globl \name
    .def \name; .scl 2; .type 32; .endef
    .endm
    function start
    function main
    function wmain
    function WinMain
    function count
    function probe
    function bump
start:
    subq $0x28, %rsp
    movl argc(%rip), %ecx
    movq argv(%rip), %rdx
    movq envp(%rip), %r8
    call main
    movl %eax, status(%rip)
    movl argc(%rip), %ecx
    movq argv(%rip), %rdx
    movq envp(%rip), %r8
    call wmain
    movl %eax, status(%rip)
    movq argv(%rip), %rcx
    xorl %edx, %edx
    movq argv(%rip), %r8
    movl $10, %r9d
    call WinMain
    movl %eax, status(%rip)
    addq $0x28, %rsp
    ret
    .balign 16
main:
    subq $0x28, %rsp
    call probe
    leaq calls(%rip), %rcx
    call bump
    movl $7, %eax
    addq $0x28, %rsp
    ret
    .balign 16
wmain:
    subq $0x28, %rsp
    call count
    addl $1, %eax
    addq $0x28, %rsp
    ret
    .balign 16
WinMain:
    pushq %rdi
    pushq %rbx
    subq $0x78, %rsp
    movsbl 1(%r8), %ebx
    addl %r9d, %ebx
    movq %rcx, %r10
    leaq 0x20(%rsp), %rdi
    xorl %eax, %eax
    movl $9, %ecx
    rep stosq
    leaq start(%rip), %rax
    movq %rax, 0x28(%rsp)
    movq %r10, 0x38(%rsp)
    leaq calls(%rip), %rax
    movq %rax, 0x60(%rsp)
    leaq 0x20(%rsp), %rcx
    call bump
    movl %ebx, %eax
    addq $0x78, %rsp
    popq %rbx
    popq %rdi
    ret
    .balign 16
probe:
    addl $1, calls(%rip)
    movq hook(%rip), %rax
    testq %rax, %rax
    jne 1f
    ret
1:  jmp *%rax
    .balign 16
bump:
    addl $2, (%rcx)
    ret
    .balign 16
count:
    xorl %eax, %eax
1:  subl $1, %ecx
    js 2f
    movslq %ecx, %r9
    movq (%rdx,%r9,8), %r9
    movzwl (%r9), %r9d
    addl %r9d, %eax
    jmp 1b
2:  ret

    .data
argc:   .long 1
status: .long 0
calls:  .long 0
        .long 0
argv:   .quad argv
envp:   .quad argv
hook:   .quad 0
