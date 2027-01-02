@ A stripped program whose Thumb entry holds a branch, never taken, two bytes into
@ an A32 function's first instruction. The walk from the entry marks that address
@ Thumb, and no mapping symbol says otherwise.
@   arm-linux-gnueabihf-as -march=armv7-a -o m.o modeguess_arm_le32.s
@   arm-linux-gnueabihf-ld -Ttext=0x10000 --build-id=none -s -o modeguess_arm_le32 m.o
	.syntax unified
	.text
	.global _start
	.thumb
	.thumb_func
_start:	movs	r0, #1
	cmp	r0, #0
	beq.n	guess
	blx	real
	b.n	.
	.balign	4
	.arm
real:	cmp	r1, #0
	.set	guess, real + 3
	movw	r3, #0x26c9
	bx	lr
