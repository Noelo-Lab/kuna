/* Clean-room repro: `_start` of a stripped program whose C runtime is linked in,
   so that nothing in the image is called `__libc_start_main`. What says which
   function is `main` is what `_start` passes: main, argc and argv, the last two
   read off the stack the kernel built.

   Built three times, freestanding and stripped (gcc 11.4.0, Ubuntu 22.04):

     F="-nostdlib -static -s -Wl,--build-id=none -Wl,-z,noseparate-code -no-pie"
     gcc $F -o startupmain_x86_64 startupmain.S
     gcc $F -DMUSL -o startupmain_musl_x86_64 startupmain.S
     gcc $F -m32 -o startupmain_i386 startupmain.S
*/
    .text
    .globl _start
_start:
#ifdef __i386__
    /* glibc's start.S for position-independent i386 code. */
    xorl %ebp, %ebp
    popl %esi
    movl %esp, %ecx
    andl $-16, %esp
    pushl %eax
    pushl %esp
    pushl %edx
    call pc_thunk
    addl $_GLOBAL_OFFSET_TABLE_, %ebx
    pushl $0
    pushl $0
    pushl %ecx
    pushl %esi
    leal main@GOTOFF(%ebx), %eax
    pushl %eax
    call start_main
    hlt
pc_thunk:
    movl (%esp), %ebx
    ret

    .p2align 4
start_main:
    movl 4(%esp), %eax
    movl 8(%esp), %ecx
    movl 12(%esp), %edx
    leal 4(%edx,%ecx,4), %ebx
    pushl %ebx
    pushl %edx
    pushl %ecx
    call *%eax
    movl %eax, %ebx
    movl $1, %eax
    int $0x80
    hlt

    .p2align 4
main:                           /* return argc < 2 ? 0 : length(argv[1]); */
    xorl %eax, %eax
    cmpl $2, 4(%esp)
    jl 1f
    movl 8(%esp), %edx
    pushl 4(%edx)
    call length
    addl $4, %esp
1:  ret

    .p2align 4
length:
    movl 4(%esp), %edx
    xorl %eax, %eax
1:  cmpb $0, (%edx,%eax)
    je 2f
    incl %eax
    jmp 1b
2:  ret
#else
# ifdef MUSL
    /* musl's crt1.c: the assembly half passes the stack pointer on, the C half
       reads argc and argv through it and jumps to the runtime. */
    xorq %rbp, %rbp
    movq %rsp, %rdi
    andq $-16, %rsp
    call start_c
start_c:
    movl (%rdi), %esi
    leaq 8(%rdi), %rdx
    xorl %r9d, %r9d
    movl $fini, %r8d
    movl $init, %ecx
    movl $main, %edi
    jmp start_main
init:
    ret
fini:
    ret
# else
    /* glibc's start.S for a non-PIE x86-64 program. */
    endbr64
    xorl %ebp, %ebp
    movq %rdx, %r9
    popq %rsi
    movq %rsp, %rdx
    andq $-16, %rsp
    pushq %rax
    pushq %rsp
    xorl %r8d, %r8d
    xorl %ecx, %ecx
    movq $main, %rdi
    call start_main
    hlt
# endif

    .p2align 4
start_main:
    movq %rdi, %rax
    movslq %esi, %rdi
    movq %rdx, %rsi
    leaq 8(%rsi,%rdi,8), %rdx
    call *%rax
    movl %eax, %edi
    movl $60, %eax
    syscall
    hlt

    .p2align 4
main:                           /* return argc < 2 ? 0 : length(argv[1]); */
    xorl %eax, %eax
    cmpl $2, %edi
    jl 1f
    movq 8(%rsi), %rdi
    call length
1:  ret

    .p2align 4
length:
    xorl %eax, %eax
1:  cmpb $0, (%rdi,%rax)
    je 2f
    incq %rax
    jmp 1b
2:  ret
#endif
    .section .note.GNU-stack,"",@progbits
