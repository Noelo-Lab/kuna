/* A loop with three conditional returns (popeq), each its own bare epilogue, on
   paths that last wrote the global differently.
   Rebuild from this directory with LLVM:
   clang --target=armv7a-none-eabi -c -o exitjoin_three.o exitjoin_three.s
 */
.syntax unified
.arch armv7-a
.arm
.text
.balign 4
.global pump
.type pump, %function
pump:
    push {r4, lr}
    ldr r2, =state
.Lloop:
    ldr r3, [r0], #4
    str r3, [r2]
    cmp r3, #1
    popeq {r4, pc}
    add r3, r3, #7
    str r3, [r2]
    cmp r3, #12
    popeq {r4, pc}
    str r1, [r2]
    subs r1, r1, #1
    popeq {r4, pc}
    b .Lloop
.ltorg
.size pump, .-pump

.data
.balign 4
.global state
.type state, %object
state: .word 0
.size state, 4
