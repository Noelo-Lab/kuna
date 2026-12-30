// callargs_predicated_arm: callees that select their pointer with a
// predicated move, in A32 (`movne`) and in a Thumb IT block (`it ne; movne`).
//
// Both lift as x86's cmov does: `CBRANCH inst_next` and then the write of r0,
// so r0 still holds the caller's value on the path that takes the branch and
// is read at `ldrb r3, [r0]`. The entry walk handed that branch the registers
// written after it, proved r0 dead, and each caller's r0 -- the result of an
// earlier call -- was dropped from the call.
	.syntax	unified
	.text
	.arm
	.globl	make
	.protected	make
	.type	make,%function
make:
	add	r0, r0, #64
	bx	lr
	.size	make, .-make

	.globl	sink
	.protected	sink
	.type	sink,%function
sink:
	mov	r3, #0
	strb	r3, [r0]
	bx	lr
	.size	sink, .-sink

	.globl	pick_a
	.protected	pick_a
	.type	pick_a,%function
pick_a:
	cmp	r2, #0
	movne	r0, r1
	ldrb	r3, [r0]
	strb	r3, [r1, #1]
	b	sink
	.size	pick_a, .-pick_a

	.globl	caller_a
	.protected	caller_a
	.type	caller_a,%function
caller_a:
	push	{r4, r5, r6, lr}
	mov	r5, r0
	mov	r0, #16
	bl	make
	mov	r4, r0
	mov	r0, #32
	bl	make
	mov	r6, r0
	strb	r5, [r4]
	strb	r5, [r6]
	mov	r1, r6
	mov	r2, r5
	mov	r0, r4
	bl	pick_a
	ldrb	r0, [r6]
	pop	{r4, r5, r6, pc}
	.size	caller_a, .-caller_a

	.thumb
	.globl	pick_t
	.protected	pick_t
	.type	pick_t,%function
	.thumb_func
pick_t:
	cmp	r2, #0
	it	ne
	movne	r0, r1
	ldrb	r3, [r0]
	strb	r3, [r1, #1]
	b	sink_t
	.size	pick_t, .-pick_t

	.globl	sink_t
	.protected	sink_t
	.type	sink_t,%function
	.thumb_func
sink_t:
	movs	r3, #0
	strb	r3, [r0]
	bx	lr
	.size	sink_t, .-sink_t

	.globl	caller_t
	.protected	caller_t
	.type	caller_t,%function
	.thumb_func
caller_t:
	push	{r4, r5, r6, lr}
	mov	r5, r0
	movs	r0, #16
	bl	make_t
	mov	r4, r0
	movs	r0, #32
	bl	make_t
	mov	r6, r0
	strb	r5, [r4]
	strb	r5, [r6]
	mov	r1, r6
	mov	r2, r5
	mov	r0, r4
	bl	pick_t
	ldrb	r0, [r6]
	pop	{r4, r5, r6, pc}
	.size	caller_t, .-caller_t

	.globl	make_t
	.protected	make_t
	.type	make_t,%function
	.thumb_func
make_t:
	adds	r0, r0, #64
	bx	lr
	.size	make_t, .-make_t
