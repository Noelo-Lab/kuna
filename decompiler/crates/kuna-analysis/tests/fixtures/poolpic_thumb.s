@ Fixture source for `poolpic_thumb`: a position-independent Thumb image. The one
@ literal-pool word, `off`, is a number that equals the Thumb address of `table`,
@ data that decodes and runs into `second`. The pool of an image loaded at any
@ address holds offsets, not addresses, so `table` is no function and `second` is.
@
@ Built with Ubuntu LLVM 21.1.8:
@
@     llvm-mc -triple=thumbv7-linux-gnueabihf -filetype=obj poolpic_thumb.s -o p.o
@     ld.lld -shared -s -z max-page-size=0x1000 --hash-style=sysv -Ttext=0x10000 p.o -o poolpic_thumb
    .syntax unified
    .thumb
    .text
    .global first
    .type first,%function
    .thumb_func
first:
    push {r4, lr}
    ldr r0, off
    bl third
    pop {r4, pc}
    .p2align 2
off:
    .word 0x10011
table:
    .short 0x1c40, 0x1c49, 0x1c52, 0x1c5b
    .thumb_func
second:
    push {r4, lr}
    movs r4, r0
    movs r0, #7
    adds r0, r0, r4
    pop {r4, pc}
    .p2align 2
    .thumb_func
third:
    push {r4, lr}
    adds r0, #3
    pop {r4, pc}
