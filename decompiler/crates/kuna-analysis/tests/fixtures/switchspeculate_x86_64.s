    .text
    .globl by_field
    .type by_field, @function
    .p2align 4
by_field:
    movl    4(%rdi), %eax
    leaq    field_table(%rip), %rcx
    movslq  (%rcx,%rax,4), %rax
    addq    %rcx, %rax
    jmp     *%rax
.Lf0:
    movl    $0x101, %eax
    ret
.Lf1:
    movl    $0x102, %eax
    ret
.Lf2:
    movl    $0x103, %eax
    ret
.Lf3:
    movl    $0x104, %eax
    ret
    .size by_field, . - by_field

    .globl from_five
    .type from_five, @function
    .p2align 4
from_five:
    movl    %edi, %eax
    jmp     *biased_table-40(,%rax,8)
.Lb5:
    movl    $0x205, %eax
    ret
.Lb6:
    movl    $0x206, %eax
    ret
.Lb7:
    movl    $0x207, %eax
    ret
    .size from_five, . - from_five

    .globl by_tag
    .type by_tag, @function
    .p2align 4
by_tag:
    movzbl  (%rdi), %eax
    leaq    tag_table(%rip), %rcx
    movslq  (%rcx,%rax,4), %rax
    addq    %rcx, %rax
    jmp     *%rax
.Lt0:
    movl    $0x301, %eax
    ret
.Lt1:
    movl    $0x302, %eax
    ret
.Lt2:
    movl    $0x303, %eax
    ret
    .size by_tag, . - by_tag

    .globl call_through
    .type call_through, @function
    .p2align 4
call_through:
    movl    %edi, %eax
    jmp     *functions(,%rax,8)
    .size call_through, . - call_through

    .globl two_kinds
    .type two_kinds, @function
    .p2align 4
two_kinds:
    pushq   %rbx
    leaq    second_table(%rip), %rbx
    movl    %esi, %eax
    pushq   %rax
    movl    %edi, %eax
    leaq    first_table(%rip), %rcx
    movslq  (%rcx,%rax,4), %rax
    addq    %rcx, %rax
    jmp     *%rax
.Lk0:
    movl    $0x501, %edi
    call    call_through
    jmp     .Lk_second
.Lk1:
    movl    $0x502, %edi
    call    call_through
.Lk_second:
    popq    %rax
    movslq  (%rbx,%rax,4), %rax
    addq    %rbx, %rax
    jmp     *%rax
.Lm0:
    movl    $0x601, %eax
    popq    %rbx
    ret
.Lm1:
    movl    $0x602, %eax
    popq    %rbx
    ret
.Lm2:
    movl    $0x603, %eax
    popq    %rbx
    ret
    .size two_kinds, . - two_kinds

    .section .rodata,"a",@progbits
    .p2align 3
functions:
    .quad   by_field, from_five, by_tag
biased_table:
    .quad   .Lb5, .Lb6, .Lb7
field_table:
    .long   .Lf0 - field_table, .Lf1 - field_table, .Lf2 - field_table, .Lf3 - field_table
tag_table:
    .long   .Lt0 - tag_table, .Lt1 - tag_table, .Lt2 - tag_table
    .long   .Lt1 + 2 - tag_table, .Lt0 - tag_table, .Lt2 + 1 - tag_table
first_table:
    .long   .Lk0 - first_table, .Lk1 - first_table
second_table:
    .long   .Lm0 - second_table, .Lm1 - second_table, .Lm2 - second_table
