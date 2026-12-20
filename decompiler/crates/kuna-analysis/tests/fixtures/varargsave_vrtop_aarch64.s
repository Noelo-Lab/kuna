// jansson's AArch64 error_set shape (varargsave_vacopy_aarch64.s) with the q1
// left past vsnprintf read again: the model does not say vsnprintf kills q1,
// and peek_vr takes its low half, __vr_top, and loads the q7 save slot below
// it, so a fold that deleted the saves would hide what peek_vr reads.
//   void err_peek(void *e, int code, const char *msg, ...)
//   static long peek_vr(void)   reads d1, loads [d1 - 16]
	.text
	.p2align 2
	.globl	err_peek
	.type	err_peek, %function
err_peek:
	sub	sp, sp, #0x170
	stp	x29, x30, [sp]
	mov	x29, sp
	stp	x19, x20, [sp, #0x10]
	mov	x20, x0
	str	q0, [sp, #0xc0]
	str	q1, [sp, #0xd0]
	str	q2, [sp, #0xe0]
	str	q3, [sp, #0xf0]
	str	q4, [sp, #0x100]
	str	q5, [sp, #0x110]
	str	q6, [sp, #0x120]
	str	q7, [sp, #0x130]
	stp	x3, x4, [sp, #0x148]
	stp	x5, x6, [sp, #0x158]
	str	x7, [sp, #0x168]
	cbz	x20, 1f
	mov	w19, w1
	add	x3, sp, #0x170
	stp	x3, x3, [sp, #0x60]
	add	x3, sp, #0x140
	str	x3, [sp, #0x70]
	mov	w0, #-40
	mov	w1, #-128
	stp	w0, w1, [sp, #0x78]
	add	x3, sp, #0x40
	ldp	q0, q1, [sp, #0x60]
	stp	q0, q1, [x3]
	add	x0, sp, #0x80
	mov	x1, #0x40
	bl	vsnprintf
	bl	peek_vr
	mov	x2, x0
	add	x1, sp, #0x80
	mov	x0, x20
	bl	err_record
1:
	ldp	x19, x20, [sp, #0x10]
	ldp	x29, x30, [sp]
	add	sp, sp, #0x170
	ret
	.size	err_peek, .-err_peek
	.p2align 2
	.hidden	peek_vr
	.globl	peek_vr
	.type	peek_vr, %function
peek_vr:
	fmov	x1, d1
	ldur	x0, [x1, #-16]
	ret
	.size	peek_vr, .-peek_vr
	.section	.note.GNU-stack,"",@progbits
