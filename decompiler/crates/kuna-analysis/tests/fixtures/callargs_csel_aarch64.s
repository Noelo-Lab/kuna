// callargs_csel_aarch64: AArch64's select, the guard beside the cmov and
// predicated-move fixtures. csel lifts with a branch inside the instruction
// (`CBRANCH (const,0x2)`), which the entry walk already scores against the
// registers the instruction was entered with, crediting none of its writes:
// x0 stays unwritten at `ldrb w3, [x0]`, and grab's caller keeps all three
// arguments.
	.text
	.globl	make
	.protected	make
	.type	make,%function
make:
	adrp	x1, buf
	add	x1, x1, :lo12:buf
	add	x0, x1, x0
	ret
	.size	make, .-make

	.globl	sink
	.protected	sink
	.type	sink,%function
sink:
	strb	wzr, [x0]
	ret
	.size	sink, .-sink

	.globl	pick
	.protected	pick
	.type	pick,%function
pick:
	cmp	w2, #0
	csel	x0, x1, x0, ne
	ldrb	w3, [x0]
	adrp	x2, g
	str	w3, [x2, :lo12:g]
	b	sink
	.size	pick, .-pick

	.globl	caller
	.protected	caller
	.type	caller,%function
caller:
	stp	x29, x30, [sp, #-48]!
	mov	x29, sp
	stp	x19, x20, [sp, #16]
	str	x21, [sp, #32]
	mov	w21, w0
	mov	x0, #16
	bl	make
	mov	x19, x0
	mov	x0, #32
	bl	make
	mov	x20, x0
	strb	w21, [x19]
	strb	w21, [x20]
	mov	x1, x20
	mov	w2, w21
	mov	x0, x19
	bl	pick
	ldrb	w0, [x20]
	ldp	x19, x20, [sp, #16]
	ldr	x21, [sp, #32]
	ldp	x29, x30, [sp], #48
	ret
	.size	caller, .-caller

	.bss
	.align	3
buf:	.zero	64
g:	.zero	4
