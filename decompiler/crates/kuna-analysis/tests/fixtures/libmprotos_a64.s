	.arch armv8-a
	.file	"libmprotos.c"
	.text
	.align	2
	.p2align 4,,11
	.global	scaled_fmod
	.type	scaled_fmod, %function
scaled_fmod:
.LFB0:
	.cfi_startproc
	stp	x29, x30, [sp, -16]!
	.cfi_def_cfa_offset 16
	.cfi_offset 29, -16
	.cfi_offset 30, -8
	mov	x29, sp
	bl	fmod
	fmov	d1, 1.0e+0
	ldp	x29, x30, [sp], 16
	.cfi_restore 30
	.cfi_restore 29
	.cfi_def_cfa_offset 0
	fadd	d0, d0, d1
	ret
	.cfi_endproc
.LFE0:
	.size	scaled_fmod, .-scaled_fmod
	.align	2
	.p2align 4,,11
	.global	decibels
	.type	decibels, %function
decibels:
.LFB1:
	.cfi_startproc
	stp	x29, x30, [sp, -16]!
	.cfi_def_cfa_offset 16
	.cfi_offset 29, -16
	.cfi_offset 30, -8
	mov	x29, sp
	bl	log10
	fmov	d1, 2.0e+1
	ldp	x29, x30, [sp], 16
	.cfi_restore 30
	.cfi_restore 29
	.cfi_def_cfa_offset 0
	fmul	d0, d0, d1
	ret
	.cfi_endproc
.LFE1:
	.size	decibels, .-decibels
	.align	2
	.p2align 4,,11
	.global	scaled_fmodf
	.type	scaled_fmodf, %function
scaled_fmodf:
.LFB2:
	.cfi_startproc
	stp	x29, x30, [sp, -16]!
	.cfi_def_cfa_offset 16
	.cfi_offset 29, -16
	.cfi_offset 30, -8
	mov	x29, sp
	bl	fmodf
	fmov	s1, 1.0e+0
	ldp	x29, x30, [sp], 16
	.cfi_restore 30
	.cfi_restore 29
	.cfi_def_cfa_offset 0
	fadd	s0, s0, s1
	ret
	.cfi_endproc
.LFE2:
	.size	scaled_fmodf, .-scaled_fmodf
	.align	2
	.p2align 4,,11
	.global	nearest
	.type	nearest, %function
nearest:
.LFB3:
	.cfi_startproc
	stp	x29, x30, [sp, -16]!
	.cfi_def_cfa_offset 16
	.cfi_offset 29, -16
	.cfi_offset 30, -8
	mov	x29, sp
	bl	lround
	add	x0, x0, 1
	ldp	x29, x30, [sp], 16
	.cfi_restore 30
	.cfi_restore 29
	.cfi_def_cfa_offset 0
	ret
	.cfi_endproc
.LFE3:
	.size	nearest, .-nearest
	.align	2
	.p2align 4,,11
	.global	mantissa
	.type	mantissa, %function
mantissa:
.LFB4:
	.cfi_startproc
	stp	x29, x30, [sp, -16]!
	.cfi_def_cfa_offset 16
	.cfi_offset 29, -16
	.cfi_offset 30, -8
	mov	x29, sp
	bl	frexp
	fadd	d0, d0, d0
	ldp	x29, x30, [sp], 16
	.cfi_restore 30
	.cfi_restore 29
	.cfi_def_cfa_offset 0
	ret
	.cfi_endproc
.LFE4:
	.size	mantissa, .-mantissa
	.align	2
	.p2align 4,,11
	.global	polar
	.type	polar, %function
polar:
.LFB5:
	.cfi_startproc
	b	sincos
	.cfi_endproc
.LFE5:
	.size	polar, .-polar
	.align	2
	.p2align 4,,11
	.global	minutes
	.type	minutes, %function
minutes:
.LFB6:
	.cfi_startproc
	stp	x29, x30, [sp, -16]!
	.cfi_def_cfa_offset 16
	.cfi_offset 29, -16
	.cfi_offset 30, -8
	mov	x29, sp
	bl	difftime
	mov	x0, 4633641066610819072
	fmov	d1, x0
	ldp	x29, x30, [sp], 16
	.cfi_restore 30
	.cfi_restore 29
	.cfi_def_cfa_offset 0
	fdiv	d0, d0, d1
	ret
	.cfi_endproc
.LFE6:
	.size	minutes, .-minutes
	.align	2
	.p2align 4,,11
	.global	grown
	.type	grown, %function
grown:
.LFB7:
	.cfi_startproc
	stp	x29, x30, [sp, -48]!
	.cfi_def_cfa_offset 48
	.cfi_offset 29, -48
	.cfi_offset 30, -40
	mov	x29, sp
	stp	d8, d9, [sp, 32]
	.cfi_offset 72, -16
	.cfi_offset 73, -8
	fmov	d8, d0
	str	x19, [sp, 16]
	.cfi_offset 19, -32
	bl	__errno_location
	fmov	d0, d8
	mov	x19, x0
	str	wzr, [x0]
	bl	exp
	fmov	d9, d0
	ldr	w0, [x19]
	cmp	w0, 34
	beq	.L18
.L16:
	adrp	x0, :got:rescale
	ldr	x0, [x0, :got_lo12:rescale]
	fmov	d0, d9
	ldr	x19, [sp, 16]
	ldp	d8, d9, [sp, 32]
	ldp	x29, x30, [sp], 48
	.cfi_remember_state
	.cfi_restore 30
	.cfi_restore 29
	.cfi_restore 19
	.cfi_restore 72
	.cfi_restore 73
	.cfi_def_cfa_offset 0
	ldr	x0, [x0]
	mov	x16, x0
	br	x16
	.p2align 2,,3
.L18:
	.cfi_restore_state
	fmov	d0, d8
	bl	overflowed
	b	.L16
	.cfi_endproc
.LFE7:
	.size	grown, .-grown
	.align	2
	.p2align 4,,11
	.global	raised
	.type	raised, %function
raised:
.LFB8:
	.cfi_startproc
	stp	x29, x30, [sp, -48]!
	.cfi_def_cfa_offset 48
	.cfi_offset 29, -48
	.cfi_offset 30, -40
	mov	x29, sp
	stp	d8, d9, [sp, 32]
	.cfi_offset 72, -16
	.cfi_offset 73, -8
	fmov	d9, d1
	fmov	d8, d0
	str	x19, [sp, 16]
	.cfi_offset 19, -32
	bl	__errno_location
	fmov	d1, d9
	fmov	d0, d8
	mov	x19, x0
	str	wzr, [x0]
	bl	pow
	fmov	d9, d0
	ldr	w0, [x19]
	cmp	w0, 34
	beq	.L22
.L20:
	adrp	x0, :got:rescale
	ldr	x0, [x0, :got_lo12:rescale]
	fmov	d0, d9
	ldr	x19, [sp, 16]
	ldp	d8, d9, [sp, 32]
	ldp	x29, x30, [sp], 48
	.cfi_remember_state
	.cfi_restore 30
	.cfi_restore 29
	.cfi_restore 19
	.cfi_restore 72
	.cfi_restore 73
	.cfi_def_cfa_offset 0
	ldr	x0, [x0]
	mov	x16, x0
	br	x16
	.p2align 2,,3
.L22:
	.cfi_restore_state
	fmov	d0, d8
	bl	overflowed
	b	.L20
	.cfi_endproc
.LFE8:
	.size	raised, .-raised
	.ident	"GCC: (Debian 12.2.0-14) 12.2.0"
	.section	.note.GNU-stack,"",@progbits
