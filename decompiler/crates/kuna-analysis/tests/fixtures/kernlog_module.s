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

.section .rodata.str1.1, "aMS", %progbits, 1
.Lwarn:  .asciz "\0014%s: up\n"
.Lname:  .asciz "log_up"
.Lcont:  .asciz "\001c"
.Lplain: .asciz "plain message\n"
.Lstray: .asciz "\001x-ray message\n"

.section .modinfo, "a", %progbits
.asciz "license=GPL"
