// passthrough_storeonly_aarch64: the libtiff TIFFWriteDirectoryTagData shape
// on AAPCS64. put takes nine arguments (the ninth on the stack), so its
// recovered list fills the register file and is no arity claim; it uses x4
// only by storing w4 as a halfword into the record x2 points at; and its body
// is longer than the bounded entry walk reads (200 nops), so a caller asks its
// first heritage what it reads. put_empty forwards x0, x1 and x2 untouched
// and passes constants after them, the last on the stack.
	.text
	.globl	put
	.type	put,%function
put:
	ldr	x9, [sp]
	add	x9, x9, x0
	add	x9, x9, x1
	add	x9, x9, x3
	add	x9, x9, x5
	add	x9, x9, x6
	add	x9, x9, x7
	strh	w4, [x2, #2]
	.rept	200
	nop
	.endr
	mov	x0, x9
	ret
	.size	put, .-put

	.globl	put_empty
	.type	put_empty,%function
put_empty:
	stp	x29, x30, [sp, #-16]!
	mov	x29, sp
	sub	sp, sp, #16
	str	xzr, [sp]
	and	w3, w3, #0xffff
	mov	x4, #0
	mov	x5, #0
	mov	x6, #0
	mov	x7, #0
	bl	put
	add	sp, sp, #16
	ldp	x29, x30, [sp], #16
	ret
	.size	put_empty, .-put_empty
