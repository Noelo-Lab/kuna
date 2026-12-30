@ Fixture for `sizedend` (listing/kuna_sizedend.rs): a literal pool behind a
@ sized function whose `st_size` leaves it out, as armcc writes one.
@
@   start_app  ends in `bl fatal_reset`; the two words its `ldr`s read follow
@              and decode as Thumb (`asrs`, `ands`, ...)     -> no entry
@
@ `fatal_reset` loops through a register, so nothing proves it no-return and
@ the walk follows the fall-through of the call into the pool.
@
@ Built with Debian 12's gcc 12.2.0 and binutils 2.40:
@   arm-linux-gnueabihf-gcc-12 -shared -nostdlib -s -Wl,--build-id=none -Wl,-z,max-page-size=0x1000 -o sizedend_pool_arm.so sizedend_pool_arm.s

        .syntax unified
        .thumb
        .text
        .p2align 2

        .globl  fatal_reset
        .type   fatal_reset, %function
        .thumb_func
fatal_reset:
        ldr     r3, [r0]
        bx      r3
        .size   fatal_reset, .-fatal_reset
        .p2align 2

        .globl  start_app
        .type   start_app, %function
        .thumb_func
start_app:
        push    {r3, lr}
        ldr     r0, =0x40021018
        ldr     r1, =0x20004000
        str     r1, [r0]
        bl      fatal_reset
        .size   start_app, .-start_app
        .p2align 2
        .ltorg

        .globl  helper
        .type   helper, %function
        .thumb_func
helper:
        adds    r0, #1
        bx      lr
        .size   helper, .-helper
