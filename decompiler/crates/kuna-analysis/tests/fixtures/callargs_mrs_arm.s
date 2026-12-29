@ arm-linux-gnueabihf-as, then arm-linux-gnueabihf-ld -Ttext 0x8000 -e caller.
@ ticks() takes nothing: `mrs r0, IPSR` clears r0 on every path and then, in a privileged mode, ors a
@ value into it. The r0 get() left there is no argument of the call to it.
	.syntax unified
	.arch armv7e-m
	.thumb
	.text
	.globl caller
	.type caller, %function
	.thumb_func
caller:
	push	{r4, lr}
	mov	r4, r0
	bl	get
	bl	ticks
	add	r0, r0, r4
	pop	{r4, pc}
	.size caller, .-caller
	.type ticks, %function
	.thumb_func
ticks:
	mrs	r0, IPSR
	cbnz	r0, 1f
	ldr	r0, =0x20000000
	ldr	r0, [r0, #4]
	bx	lr
1:	mvn	r0, #5
	bx	lr
	.ltorg
	.size ticks, .-ticks
	.type get, %function
	.thumb_func
get:
	ldr	r1, =0x20000000
	str	r0, [r1, #8]
	ldr	r0, [r0, #4]
	bx	lr
	.ltorg
	.size get, .-get
