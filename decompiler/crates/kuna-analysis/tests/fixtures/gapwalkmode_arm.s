@ Fixture source for `gapwalkmode_arm`: a stripped interworking image. The A32
@ entry point calls the Thumb function `hub`, which calls the Thumb functions
@ below it. With the option `armwalkmode` off kuna reads those as A32. Nothing
@ calls `lost`, so only the gap walk finds it. Read as A32, its
@ `lsls r3,r1,#1; cmp r3,#0` is a `blcs` into the middle of a later function, and
@ the number it loads is the `bx lr` that ends it.
@
@ Built with Ubuntu LLVM 21.1.8:
@
@     llvm-mc -triple=armv7-linux-gnueabihf -filetype=obj gapwalkmode_arm.s -o m.o
@     ld.lld -static -s -z max-page-size=0x1000 -z noseparate-code --image-base=0x10000 m.o -o gapwalkmode_arm
    .syntax unified
    .eabi_attribute 6, 10
    .eabi_attribute 8, 1
    .eabi_attribute 9, 2
    .text
    .arm
    .global _start
    .type _start,%function
_start:
    mov r0, #1
    mov r1, #2
    blx hub
    mov r7, #1
    svc #0
1:  b 1b
    .thumb
    .macro leaf name, n
    .type \name,%function
    .thumb_func
\name:
    push {r7}
    sub sp, #12
    add r7, sp, #0
    str r0, [r7, #4]
    str r1, [r7, #0]
    ldr r3, [r7, #4]
    ldr r2, [r7, #0]
    adds r3, #\n
    muls r3, r2, r3
    mov r0, r3
    adds r7, #12
    mov sp, r7
    pop {r7}
    bx lr
    nop
    .endm
    .irp n, 1,2,3,4,5,6
    leaf f\n, \n
    .endr
    .p2align 2
    .type lost,%function
    .thumb_func
lost:
    push {r7}
    sub sp, #12
    add r7, sp, #0
    str r0, [r7, #4]
    str r1, [r7, #0]
    ldr r3, [r7, #0]
    lsls r3, r1, #1
    cmp r3, #0
    beq 1f
    ldr r3, [r7, #4]
    ldr r3, word
1:  mov r0, r3
    adds r7, #12
    mov sp, r7
    pop {r7}
    bx lr
    .p2align 2
word:
    .word 0xe12fff1e
    .irp n, 7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24
    leaf f\n, \n
    .endr
    .p2align 2
    .type victim,%function
    .thumb_func
victim:
    push {r7}
    sub sp, #12
    add r7, sp, #0
    str r0, [r7, #4]
    str r1, [r7, #0]
    .rept 40
    ldr r3, [r7, #4]
    ldr r2, [r7, #0]
    adds r3, r3, r2
    str r3, [r7, #4]
    .endr
    mov r0, r3
    adds r7, #12
    mov sp, r7
    pop {r7}
    bx lr
    .p2align 2
    .type hub,%function
    .thumb_func
hub:
    push {r4, lr}
    movs r4, r0
    .irp n, 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24
    movs r1, r4
    bl f\n
    .endr
    movs r1, r4
    bl victim
    pop {r4, pc}
