@ A conditional return of r0 ahead of a tail call to a callee that overwrites r0.
	.file "preparedreturn_arm.s"
	.syntax unified
	.arch armv7-a
	.arm
	.text
	.globl differ
	.type differ,%function
differ:
	cmp r0,#0
	moveq r0,#7
	cmp r1,#0
	bxeq lr
	b total
	.size differ,.-differ

	.globl inverse
	.type inverse,%function
inverse:
	cmp r0,#0
	moveq r0,#7
	bxne lr
	b total
	.size inverse,.-inverse

@ The early shape with a Thumb callee that takes nothing.
	.globl early
	.type early,%function
early:
	add r0,r0,r0,lsl #1
	cmp r1,#0
	bne 1f
	bx lr
1:	push {r4,lr}
	bl still
	mov r0,#0
	pop {r4,pc}
	.size early,.-early

@ GCC's Thumb code for int f(int a, int b, int c, int d) { int r = c; if (d < 0)
@ { still(); return a; } return r; }: r is copied into r0 ahead of the branch.
	.globl moved
	.thumb
	.thumb_func
	.type moved,%function
moved:
	push {r4,lr}
	mov r4,r0
	mov r0,r2
	cmp r3,#0
	blt 1f
2:	pop {r4,pc}
1:	bl still
	mov r0,r4
	b 2b
	.size moved,.-moved
	.arm

	.hidden still
	.thumb
	.thumb_func
	.type still,%function
still:
	movs r2,#1
	adds r2,#1
	bx lr
	.size still,.-still
	.arm

	.hidden total
	.type total,%function
total:
	ldr r0,=counter
	ldr r0,[r0]
	add r0,r0,r0,lsl #1
	bx lr
	.ltorg
	.size total,.-total

	.bss
	.balign 4
counter:
	.word 0
