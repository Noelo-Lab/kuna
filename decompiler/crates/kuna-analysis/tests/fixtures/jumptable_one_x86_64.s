# A static executable whose one_entry holds a real jump table of one entry (a bounds check, then
# a load from a table in .rodata and jmp *%rax), and no PLT stub.
# Build: zig cc -target x86_64-linux-gnu -nostdlib -static -no-pie -o jumptable_one_x86_64 jumptable_one_x86_64.s
.text
.globl _start
_start:
    mov $5, %edi
    call one_entry
    mov %eax, %edi
    mov $60, %eax
    syscall
.globl one_entry
.type one_entry,@function
one_entry:
    cmp $0, %edi
    ja .Lout
    mov %edi, %edi
    lea .Ltab(%rip), %rax
    mov (%rax,%rdi,8), %rax
    jmp *%rax
.Lcase0:
    lea 7(%rdi), %eax
    ret
.Lout:
    xor %eax, %eax
    ret
.size one_entry, .-one_entry
.section .rodata
.balign 8
.Ltab:
    .quad .Lcase0
