@ A32 code over two data bytes, then Thumb code at 2 mod 4 that only a `$t`
@ mapping symbol marks, then A32 again, twice. The first word of data and code
@ does not decode as A32, the second does.
@   arm-linux-gnueabihf-as -march=armv7-a -o m.o modeswitch_arm_le32.s
@   arm-linux-gnueabihf-ld -Ttext=0x10000 --build-id=none -o modeswitch_arm_le32 m.o
	.syntax unified
	.text
	.global _start
	.type _start, %function
_start:
	.arm
	b	1f
	.byte	0xff, 0xff
	.thumb
	movs	r0, #1
	bx	lr
	.balign	4
	.arm
1:	b	2f
	.byte	0xb8, 0xfe
	.thumb
	ldr	r0, [r1]
	bx	lr
	.balign	4
	.arm
2:	mov	r1, #2
	bx	lr
