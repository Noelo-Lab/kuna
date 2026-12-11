.text
.p2align 4
.globl literal
.type literal,@function
literal:
    .fill 6,1,0x90
    .byte 0x48,0xb8
    .byte 0xff,0x25
    .long strlen@GOTPCREL-4
    .byte 0x66,0x90
    ret
.size literal,.-literal

#ifdef WITH_PLT
.globl drop
.type drop,@function
drop:
    jmp free@PLT
.size drop,.-drop

.globl current_address
.type current_address,@function
current_address:
    sub $8,%rsp
    lea current@TLSDESC(%rip),%rax
    call *current@TLSCALL(%rax)
    add %fs:0,%rax
    add $8,%rsp
    ret
.size current_address,.-current_address
#endif
.section .note.GNU-stack,"",@progbits
