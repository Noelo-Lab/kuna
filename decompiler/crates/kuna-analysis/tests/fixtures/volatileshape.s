@ Device-register shapes for option volatileshape (kuna-cli/tests/volatileshape_cli.rs,
@ tests/stages/kuna-volatileshape.xml). Built with:
@   clang -target thumbv7m-none-eabi -c volatileshape.s -o v.o
@   llvm-objcopy -O binary --only-section=.text v.o v.bin
@ and wrapped in an ELF at 0x08000000 with a 16-word Cortex-M vector table whose
@ reset vector is keep_status; .text (flash_program) starts at 0x08000040.
@ The registers at 0x40013c00 / 0x40023c00 are in the peripheral region a
@ Cortex-M firmware reads as volatile.
@
@ int flash_program(unsigned *addr, unsigned data)
@ { int status = flash_wait();
@   if (status == 9) { FCR &= ~0x300; FCR |= 0x200; *addr = data; status = flash_wait(); FCR &= ~1; }
@   return status; }
@ void exti_enable(int io, int enable)
@ { unsigned line = line_of(io); if (!line) return; if (enable) IMR |= line; else IMR &= ~line; }
 .syntax unified
 .thumb
 .text
 .global flash_program
 .thumb_func
flash_program:
fp_body:
 push {r4,r5,r6,lr}
 mov r5,r0
 mov r4,r1
 bl flash_wait
 cmp r0,#9
 beq 1f
2:
 pop {r4,r5,r6,pc}
1:
 ldr r6,=0x40023c00
 ldr r3,[r6,#0x10]
 bic r3,r3,#0x300
 str r3,[r6,#0x10]
 ldr r3,[r6,#0x10]
 orr r3,r3,#0x200
 str r3,[r6,#0x10]
 str r4,[r5]
 bl flash_wait
 ldr r3,[r6,#0x10]
 bic r3,r3,#0x1
 str r3,[r6,#0x10]
 b 2b
 .ltorg

 .global exti_enable
 .thumb_func
exti_enable:
 push {r4,lr}
 mov r4,r1
 bl line_of
 cbz r0,3f
 ldr r3,=0x40013c00
 ldr r2,[r3]
 cbz r4,4f
 orrs r0,r0,r2
 str r0,[r3]
3:
 pop {r4,pc}
4:
 bic r0,r2,r0
 str r0,[r3]
 pop {r4,pc}
 .ltorg


 .thumb_func
flash_wait:
 ldr r0,=0x20000000
 ldr r0,[r0]
 bx lr
 .ltorg


 .thumb_func
line_of:
 ldr r1,=0x20000004
 ldr r0,[r1,r0,lsl #2]
 bx lr
 .ltorg

 .global keep_status
 .thumb_func
keep_status:
 push {r4,lr}
 bl fp_body
 ldr r1,=0x20000010
 str r0,[r1]
 pop {r4,pc}
 .ltorg
