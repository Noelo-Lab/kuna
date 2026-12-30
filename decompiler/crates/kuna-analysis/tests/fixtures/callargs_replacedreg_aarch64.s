// callargs_replacedreg_aarch64: registers a callee writes in pieces.
//
// sub(a, b) is box2d's b2Sub from gcc -O0: `bfxil x0` and `bfi x0` replace the two halves of x0, so what it held is
// gone. The callee walk took each for a read of x0, and the call got the pointer its caller had left there.
	.text
	.type	sub,%function
sub:
	fsub	s2, s0, s2
	fsub	s0, s1, s3
	fmov	w1, s2
	bfxil	x0, x1, #0, #32
	fmov	w1, s0
	bfi	x0, x1, #32, #32
	mov	x1, x0
	lsr	w1, w1, #0
	lsr	x0, x0, #32
	fmov	s0, w1
	fmov	s1, w0
	ret
	.size	sub, .-sub
	.globl	use
	.protected	use
	.type	use,%function
use:
	stp	x29, x30, [sp, #-32]!
	mov	x29, sp
	stp	x19, x20, [sp, #16]
	mov	x19, x0
	ldr	x0, [x19, #80]
	ldp	s0, s1, [x0]
	ldp	s2, s3, [x0, #8]
	bl	sub
	stp	s0, s1, [x19, #88]
	ldp	x19, x20, [sp, #16]
	ldp	x29, x30, [sp], #32
	ret
	.size	use, .-use
