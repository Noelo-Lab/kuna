# gotimports.c, aarch64-linux-gnu-gcc 12.2: gcc -O2 -fPIC -fno-plt -fno-builtin -fno-asynchronous-unwind-tables -fno-unwind-tables -S
# Linked with no libraries, so every import stays undefined and is called through its GOT slot.
	.arch armv8-a
	.file	"gotimports.c"
	.text
	.align	2
	.p2align 4,,11
	.global	later
	.type	later, %function
later:
	stp	x29, x30, [sp, -32]!
	movi	d0, #0
	mov	x29, sp
	ldr	x1, [x1]
	str	x19, [sp, 16]
	mov	x19, x0
	ldr	x0, [x0]
	cmp	x0, x1
	beq	.L1
	adrp	x2, :got:elapsed
	ldr	x2, [x2, :got_lo12:elapsed]
	blr	x2
	ldr	d1, [x19, 8]
	scvtf	d1, d1
	fadd	d0, d1, d0
.L1:
	ldr	x19, [sp, 16]
	ldp	x29, x30, [sp], 32
	ret
	.size	later, .-later
	.align	2
	.p2align 4,,11
	.global	scaled_fmod
	.type	scaled_fmod, %function
scaled_fmod:
	adrp	x0, :got:fmod
	ldr	x0, [x0, :got_lo12:fmod]
	stp	x29, x30, [sp, -16]!
	mov	x29, sp
	blr	x0
	fadd	d0, d0, d0
	ldp	x29, x30, [sp], 16
	ret
	.size	scaled_fmod, .-scaled_fmod
	.align	2
	.p2align 4,,11
	.global	minutes
	.type	minutes, %function
minutes:
	adrp	x2, :got:difftime
	ldr	x2, [x2, :got_lo12:difftime]
	stp	x29, x30, [sp, -16]!
	mov	x29, sp
	blr	x2
	mov	x0, 4633641066610819072
	fmov	d1, x0
	ldp	x29, x30, [sp], 16
	fdiv	d0, d0, d1
	ret
	.size	minutes, .-minutes
	.align	2
	.p2align 4,,11
	.global	twice
	.type	twice, %function
twice:
	adrp	x4, :got:ext4
	ldr	x4, [x4, :got_lo12:ext4]
	stp	x29, x30, [sp, -16]!
	mov	x3, 64
	mov	x29, sp
	mov	x1, x3
	mov	w2, 0
	blr	x4
	mov	w0, 1
	ldp	x29, x30, [sp], 16
	ret
	.size	twice, .-twice
	.ident	"GCC: (Debian 12.2.0-14) 12.2.0"
	.section	.note.GNU-stack,"",@progbits
