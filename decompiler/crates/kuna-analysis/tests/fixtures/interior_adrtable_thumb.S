@ interior_adrtable_thumb: a Thumb-2 function, `dispatch`, that jumps through a
@ table of offsets it addresses with `adr` (`adr r3, table; ldr.w r5, [r3, r5,
@ lsl #2]; add r3, r5; bx r3`, the shape GCC 14 gives busybox's less_main),
@ indexed by a word read from the caller's memory, so the walk cannot read it.
@ Its case opens with the prologue the 24 `f*` functions share, so the gap walk
@ accepts it; it forms the address of `message` and calls `sink`. The table's
@ words after its one entry decode as the same case calling `decoy`; the
@ assembler marks them `$d`, and only that mapping symbol says they are data.
@ Build: arm-linux-gnueabihf-as -march=armv7-a -o a.o interior_adrtable_thumb.S
@        arm-linux-gnueabihf-ld -static -e _start -o interior_adrtable_thumb a.o
@        arm-linux-gnueabihf-objcopy --wildcard --strip-symbol='$a*' \
@            --strip-symbol='$d*' --strip-symbol='$t*' interior_adrtable_thumb \
@            interior_adrtable_thumb_nomap
	.syntax unified
	.thumb
	.text

	.macro FN name
	.global \name
	.type \name,%function
	.thumb_func
\name:
	push {r4, lr}
	mov r4, r0
	adds r0, r4, #1
	pop {r4, pc}
	.size \name, .-\name
	.endm

	.global _start
	.type _start,%function
	.thumb_func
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
	movs r0, #0
	ldr r1, .Loffset
	bl dispatch
	pop {r4, pc}
	.p2align 2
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
	.thumb_func
sink:
	bx lr
	.size sink, .-sink

	.global dispatch
	.type dispatch,%function
	.thumb_func
dispatch:
	push {r4, r5, lr}
	ldr r5, [r1]
	adr r3, .Ltable
	ldr.w r5, [r3, r5, lsl #2]
	add r3, r5
	bx r3
	.p2align 2
.Ltable:
	.word .Lcase - .Ltable + 1
	.short 0xb510
	.short 0x4604
	.short 0xf000 | (((decoy - (. + 4)) >> 12) & 0x3ff)
	.short 0xf800 | (((decoy - (. + 2)) >> 1) & 0x7ff)
	.short 0xbd10
	.short 0xbf00
.Lcase:
	push {r4, lr}
	mov r4, r0
	ldr r0, .Lmessage
.Lpc:
	add r0, pc
	bl sink
	pop {r4, pc}
	.p2align 2
.Lmessage:
	.word message - (.Lpc + 4)
	.size dispatch, .-dispatch

	.global decoy
	.type decoy,%function
	.thumb_func
decoy:
	bx lr
	.size decoy, .-decoy

	.section .rodata
message:
	.asciz "reached only through the table"

	.data
offset:
	.word 0
