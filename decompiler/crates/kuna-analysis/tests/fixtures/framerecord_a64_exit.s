// An early exit with its own copy of the epilogue, as GCC lays out optimized code:
// the frame record is restored on a path with no call since the prologue saved it.
	.text
	.global	early
	.type	early, %function
early:
	stp	x29, x30, [sp, #-16]!
	mov	x29, sp
	adrp	x8, :got:state
	ldr	x8, [x8, :got_lo12:state]
	ldr	w0, [x8]
	cbz	w0, 1f
	adrp	x8, :got:gp
	ldr	x8, [x8, :got_lo12:gp]
	ldr	x0, [x8]
	mov	x3, #64
	mov	w2, #0
	mov	x1, x3
	bl	ext_fill4
	mov	w0, #1
	ldp	x29, x30, [sp], #16
	ret
1:	ldp	x29, x30, [sp], #16
	ret
	.size	early, .-early
