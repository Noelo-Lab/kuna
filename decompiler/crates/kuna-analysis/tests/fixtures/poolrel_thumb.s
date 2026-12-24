@ Fixture source for `poolrel_thumb`: a position-independent Thumb image whose
@ literal pool holds the address of `callback`, which nothing else names. A
@ R_ARM_RELATIVE relocation covers the word, so it is a code pointer, unlike the
@ offset in `poolpic_thumb`, and `callback` is a function.
@
@ Built with Ubuntu LLVM 21.1.8:
@
@     llvm-mc -triple=thumbv7-linux-gnueabihf -filetype=obj poolrel_thumb.s -o p.o
@     ld.lld -shared -s -z notext -z max-page-size=0x1000 --hash-style=sysv -Ttext=0x10000 p.o -o poolrel_thumb
@
@ `poolrelr_thumb` is the same image with the relocation packed into `.relr.dyn`:
@ the same link with `--pack-dyn-relocs=relr`.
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
    .word callback
    .type callback,%function
    .thumb_func
callback:
    cmp r0, r2
    bgt 1f
    push {r4, r5, r6, lr}
    movs r4, r0
    movs r5, r1
    bl third
    adds r0, r0, r5
    pop {r4, r5, r6, pc}
1:  mov r0, r1
    bx lr
    .p2align 2
    .type third,%function
    .thumb_func
third:
    push {r4, lr}
    adds r0, #3
    pop {r4, pc}
