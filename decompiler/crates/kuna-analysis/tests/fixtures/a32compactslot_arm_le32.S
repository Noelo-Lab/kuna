@ a32compactslot_arm_le32: an A32 compact switch (GCC -Os shape: ldrb from a
@ PC-relative .rodata table, add pc,pc,rN,lsl #2, a nop slot) and, in a later
@ function's literal pool, a word that holds the slot's address with bit 0 set.
@ Build: arm-linux-gnueabihf-as -march=armv7-a -o a.o a32compactslot_arm_le32.S
@        arm-linux-gnueabihf-ld -static -e _start -o a32compactslot_arm_le32 a.o
	.syntax unified
	.arm
	.text
	.global _start
	.type _start,%function
_start:
	mov r0, #2
	bl dispatch
	bl other
	b _start
	.size _start, .-_start

	.global dispatch
	.type dispatch,%function
dispatch:
	push {r4, lr}
	ldr r3, .Lpool
.Lbase:
	add r3, pc, r3
	cmp r0, #3
	bhi .Ldefault
	ldrb r0, [r3, r0]
.Ldispatch:
	add pc, pc, r0, lsl #2
.Lslot:
	nop
.Lcase0:
	mov r0, #10
	pop {r4, pc}
.Lcase1:
	mov r0, #11
	pop {r4, pc}
.Lcase2:
	mov r0, #12
	pop {r4, pc}
.Ldefault:
	mov r0, #0
	pop {r4, pc}
.Lpool:
	.word .Ltable - (.Lbase + 8)
	.size dispatch, .-dispatch

	.global other
	.type other,%function
other:
	ldr r0, .Lword
	bx lr
.Lword:
	.word .Lslot + 1
	.size other, .-other

	.section .rodata
.Ltable:
	.byte (.Lcase0 - .Ldispatch - 8) / 4
	.byte (.Lcase1 - .Ldispatch - 8) / 4
	.byte (.Lcase2 - .Ldispatch - 8) / 4
	.byte (.Lcase1 - .Ldispatch - 8) / 4
