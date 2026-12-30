// gcc -O2 shape of jansson's AArch64 error_set: three named parameters, the
// va_list copied through q0 and q1 for vsnprintf, which takes it by reference.
//   void err_set(void *e, int code, const char *msg, ...)
//   void err_value(void *e, double v) { err_set(e, 3, "%f", v); }
	.text
	.p2align 2
	.globl	err_set
	.type	err_set, %function
err_set:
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
	add	x1, sp, #0x80
	mov	x0, x20
	mov	w2, w19
	bl	err_record
1:
	ldp	x19, x20, [sp, #0x10]
	ldp	x29, x30, [sp]
	add	sp, sp, #0x170
	ret
	.size	err_set, .-err_set
	.globl	err_value
	.type	err_value, %function
err_value:
	adrp	x2, .LCf
	add	x2, x2, :lo12:.LCf
	mov	w1, #3
	b	err_set
	.size	err_value, .-err_value
	.section	.rodata.str1.1,"aMS",@progbits,1
.LCf:	.string	"%f"
	.section	.note.GNU-stack,"",@progbits
