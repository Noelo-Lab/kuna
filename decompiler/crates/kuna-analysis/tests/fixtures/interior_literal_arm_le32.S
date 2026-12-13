@ interior_literal_arm_le32: interior_xref_arm_le32 with its mapping symbols
@ stripped. `dispatch`'s case, reached only through a computed jump the walk
@ cannot follow, also loads the second of the words after its literal. Those
@ words decode as the same case calling `decoy`; with no `$d` to say so, only
@ that load says the word, and so the bytes, are data.
@ Build: arm-linux-gnueabihf-as -march=armv7-a -o a.o interior_literal_arm_le32.S
@        arm-linux-gnueabihf-ld -static -e _start -o a.out a.o
@        arm-linux-gnueabihf-objcopy --wildcard --strip-symbol='$a*' \
@            --strip-symbol='$d*' --strip-symbol='$t*' a.out interior_literal_arm_le32
	.syntax unified
	.arm
	.text

	.macro FN name
	.global \name
	.type \name,%function
\name:
	push {r4, lr}
	mov r4, r0
	add r0, r4, #1
	pop {r4, pc}
	.size \name, .-\name
	.endm

	.global _start
	.type _start,%function
_start:
	push {r4, lr}
	bl f00
	bl f01
	bl f02
	bl f03
	bl f04
	bl f05
	bl f06
	bl f07
	bl f08
	bl f09
	bl f10
	bl f11
	bl f12
	bl f13
	bl f14
	bl f15
	bl f16
	bl f17
	bl f18
	bl f19
	bl f20
	bl f21
	bl f22
	bl f23
	mov r0, #0
	ldr r1, .Loffset
	bl dispatch
	pop {r4, pc}
.Loffset:
	.word offset
	.size _start, .-_start

	FN f00
	FN f01
	FN f02
	FN f03
	FN f04
	FN f05
	FN f06
	FN f07
	FN f08
	FN f09
	FN f10
	FN f11
	FN f12
	FN f13
	FN f14
	FN f15
	FN f16
	FN f17
	FN f18
	FN f19
	FN f20
	FN f21
	FN f22
	FN f23

	.global sink
	.type sink,%function
sink:
	bx lr
	.size sink, .-sink

	.global dispatch
	.type dispatch,%function
dispatch:
	push {r4, lr}
	mov r4, r0
	ldr r3, [r1]
	add pc, pc, r3
	nop
.Lcase:
	push {r4, lr}
	mov r4, r0
	ldr r0, .Lmessage
.Lpc:
	add r0, pc, r0
	ldr r1, .Lwords + 4
	bl sink
	pop {r4, pc}
.Lmessage:
	.word message - (.Lpc + 8)
.Lwords:
	.word 0xe92d4010
	.word 0xe1a04000
	.word 0xeb000000 | (((decoy - (. + 8)) >> 2) & 0xffffff)
	.word 0xe8bd8010
	.size dispatch, .-dispatch

	.global decoy
	.type decoy,%function
decoy:
	bx lr
	.size decoy, .-decoy

	.section .rodata
message:
	.asciz "reached only through the computed jump"

	.data
offset:
	.word 0
