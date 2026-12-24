/* A relocatable object shaped like a Linux kernel module: a .modinfo section
   and printk formats that open with KERN_SOH and a level character.
   Rebuild from this directory with LLVM:
   clang --target=armv7a-none-eabi -c -o kernlog_module.o kernlog_module.s
 */
.syntax unified
.arch armv7-a
.arm
.text
.balign 4
.global log_up
.type log_up, %function
log_up:
    push {r4, lr}
    ldr r0, =.Lwarn             /* KERN_WARNING "%s: up\n" */
    ldr r1, =.Lname
    bl printk
    ldr r0, =.Lcont             /* KERN_CONT alone */
    bl printk
    ldr r0, =.Lplain            /* no prefix */
    bl printk
    ldr r0, =.Lstray            /* 0x01 before a character that is no level */
    bl printk
    pop {r4, pc}
.ltorg
.size log_up, .-log_up

/* level is the integer 0x3401, the bytes of KERN_WARNING; it keeps its name. */
.global get_level
.type get_level, %function
get_level:
    ldr r0, =level
    ldr r0, [r0]
    bx lr
.ltorg
.size get_level, .-get_level

/* The table ends where a message starts, and the walk stops at that address.
   Its word 0x3401 is passed by address and is no KERN_WARNING. */
.global walk
.type walk, %function
walk:
    push {r4, lr}
    ldr r4, =.Ltab
1:  ldr r0, [r4], #4
    bl visit
    ldr r3, =.Ltabend
    cmp r4, r3
    bne 1b
    ldr r0, =.Ltab+4
    bl visit
    ldr r0, =.Ltabend           /* KERN_ERR "walked\n" */
    bl printk
    pop {r4, pc}
.ltorg
.size walk, .-walk

/* The same walk over halfwords: the end is compared through a cast. */
.global walk_short
.type walk_short, %function
walk_short:
    push {r4, lr}
    ldr r4, =.Lhalf
1:  ldrsh r0, [r4], #2
    bl visit
    ldr r3, =.Lhalfend
    cmp r4, r3
    bne 1b
    ldr r0, =.Lhalfend          /* KERN_INFO "halves\n" */
    bl printk
    pop {r4, pc}
.ltorg
.size walk_short, .-walk_short

/* And over 8-byte records read through a byte pointer. */
.global walk_records
.type walk_records, %function
walk_records:
    push {r4, lr}
    ldr r4, =.Lrec
1:  ldrb r0, [r4]
    ldr r1, [r4, #4]
    bl visit
    add r4, r4, #8
    ldr r3, =.Lrecend
    cmp r4, r3
    bne 1b
    ldr r0, =.Lrecend           /* KERN_DEBUG "records\n" */
    bl printk
    pop {r4, pc}
.ltorg
.size walk_records, .-walk_records

/* A byte table whose middle reads as KERN_CRIT "3353". */
.global pass_bytes
.type pass_bytes, %function
pass_bytes:
    ldr r0, =bytes+1
    b visit
.ltorg
.size pass_bytes, .-pass_bytes

.section .rodata.str1.1, "aMS", %progbits, 1
.Lwarn:  .asciz "\0014%s: up\n"
.Lname:  .asciz "log_up"
.Lcont:  .asciz "\001c"
.Lplain: .asciz "plain message\n"
.Lstray: .asciz "\001x-ray message\n"

.section .rodata, "a", %progbits
.balign 4
.Ltab:   .word 0, 0x3401, 0, 7
.Ltabend: .asciz "\0013walked\n"
.balign 4
.Lhalf:  .hword 5, 6, 7, 8
.Lhalfend: .asciz "\0016halves\n"
.balign 4
.Lrec:   .word 1, 10, 2, 20
.Lrecend: .asciz "\0017records\n"
.global bytes
.type bytes, %object
bytes:   .byte 0, 1, '2', '3', '3', '5', '3', 0, 2
.size bytes, .-bytes

.data
.balign 4
.global level
.type level, %object
.word 0
level: .word 0x3401
.size level, 4

.section .modinfo, "a", %progbits
.asciz "license=GPL"
