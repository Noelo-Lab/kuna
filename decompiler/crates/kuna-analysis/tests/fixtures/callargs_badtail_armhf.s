@ arm-linux-gnueabihf-gcc 12 -mthumb -shared -nostdlib -s
@ -Wl,-Bsymbolic. pack() is what gcc
@ -O2 -fstack-clash-protection emits for a function that hands its four
@ arguments' values on by a tail branch, and the branch ends at bytes kuna
@ reads as no instruction (libnghttp2 nghttp2_pack_settings_payload2, whose
@ target it decodes as ARM code). r0 is only copied for that last call, so the
@ decompiled body, cut there, no longer uses it. pack_out() must still pass it.
	.syntax unified
	.arch armv7-a
	.text
	.p2align 2
	.type	check,%function
	.thumb_func
check:
	movs	r2, #0
	cmp	r0, r1
	it	gt
	movgt	r2, #1
	mov	r0, r2
	bx	lr
	.size	check, .-check
	.p2align 2
	.globl	pack
	.type	pack,%function
	.thumb_func
pack:
	push	{r3, r4, r5, r6, r7, lr}
	mov	r12, #4096
	sub	r12, sp, r12
	str	r0, [r12, #4072]
	mov	r6, r1
	mov	r7, r0
	mov	r1, r3
	mov	r0, r2
	mov	r5, r2
	mov	r4, r3
	bl	check
	cbz	r0, 2f
	movs	r3, #6
	mul	r3, r4, r3
	cmp	r3, r6
	bhi	1f
	mov	r2, r4
	mov	r1, r5
	mov	r0, r7
	pop.w	{r3, r4, r5, r6, r7, lr}
	b.w	3f
1:	mvn	r0, #524
	pop	{r3, r4, r5, r6, r7, pc}
2:	mvn	r0, #500
	pop	{r3, r4, r5, r6, r7, pc}
3:	.short	0xffff, 0xffff, 0xffff, 0xffff
	.size	pack, .-pack
	.p2align 2
	.globl	pack_out
	.type	pack_out,%function
	.thumb_func
pack_out:
	push	{r4, lr}
	bl	pack
	adds	r0, #1
	pop	{r4, pc}
	.size	pack_out, .-pack_out
	.section .note.GNU-stack,"",%progbits
