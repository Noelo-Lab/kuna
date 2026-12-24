/* Rebuild from this directory with LLVM:
   clang --target=armv7a-none-eabi -c -o arm_mov_abs_fixture.o arm_mov_abs_fixture.s
   llvm-readelf -Wr arm_mov_abs_fixture.o
   llvm-objdump -dr arm_mov_abs_fixture.o
 */
.syntax unified
.arch armv7-a
.arm
.text
.balign 4
.global arm_abs_value
.type arm_abs_value, %function
arm_abs_value:
    /* A REL pair: the addend 4 sits in each instruction's imm16. */
    movw r0, #:lower16:arm_abs_words+4
    movt r0, #:upper16:arm_abs_words+4
    ldr r0, [r0]
    /* A Thumb function: MOVW alone carries the mode bit. */
    movw r1, #:lower16:arm_abs_thumb
    movt r1, #:upper16:arm_abs_thumb
    /* A negative addend: imm16 0xfffc is -4 in both halves, not 0xfffc0000. */
    movw r2, #:lower16:arm_abs_words-4
    movt r2, #:upper16:arm_abs_words-4
    bx lr
.size arm_abs_value, .-arm_abs_value

.thumb
.global arm_abs_thumb
.type arm_abs_thumb, %function
.thumb_func
arm_abs_thumb:
    bx lr
.size arm_abs_thumb, .-arm_abs_thumb

.section .rodata.arm_abs_words, "a", %progbits
.balign 4
.global arm_abs_words
.type arm_abs_words, %object
arm_abs_words:
    .word 0x11111111
    .word 0x22222222
.size arm_abs_words, .-arm_abs_words
