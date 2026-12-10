	.file	"libmprotos.c"
	.text
	.p2align 4
	.globl	scaled_fmod
	.type	scaled_fmod, @function
scaled_fmod:
	pushl	%ebx
	call	__x86.get_pc_thunk.bx
	addl	$_GLOBAL_OFFSET_TABLE_, %ebx
	subl	$8, %esp
	pushl	28(%esp)
	pushl	28(%esp)
	pushl	28(%esp)
	pushl	28(%esp)
	call	fmod@PLT
	addl	$24, %esp
	fld1
	popl	%ebx
	faddp	%st, %st(1)
	ret
	.size	scaled_fmod, .-scaled_fmod
	.p2align 4
	.globl	decibels
	.type	decibels, @function
decibels:
	pushl	%ebx
	call	__x86.get_pc_thunk.bx
	addl	$_GLOBAL_OFFSET_TABLE_, %ebx
	subl	$16, %esp
	pushl	28(%esp)
	pushl	28(%esp)
	call	log10@PLT
	flds	.LC1@GOTOFF(%ebx)
	addl	$24, %esp
	popl	%ebx
	fmulp	%st, %st(1)
	ret
	.size	decibels, .-decibels
	.p2align 4
	.globl	scaled_fmodf
	.type	scaled_fmodf, @function
scaled_fmodf:
	pushl	%ebx
	call	__x86.get_pc_thunk.bx
	addl	$_GLOBAL_OFFSET_TABLE_, %ebx
	subl	$32, %esp
	pushl	44(%esp)
	pushl	44(%esp)
	call	fmodf@PLT
	fld1
	fsts	28(%esp)
	addl	$40, %esp
	faddp	%st, %st(1)
	popl	%ebx
	ret
	.size	scaled_fmodf, .-scaled_fmodf
	.p2align 4
	.globl	nearest
	.type	nearest, @function
nearest:
	pushl	%ebx
	call	__x86.get_pc_thunk.bx
	addl	$_GLOBAL_OFFSET_TABLE_, %ebx
	subl	$16, %esp
	pushl	28(%esp)
	pushl	28(%esp)
	call	lround@PLT
	addl	$24, %esp
	addl	$1, %eax
	popl	%ebx
	ret
	.size	nearest, .-nearest
	.p2align 4
	.globl	mantissa
	.type	mantissa, @function
mantissa:
	pushl	%ebx
	call	__x86.get_pc_thunk.bx
	addl	$_GLOBAL_OFFSET_TABLE_, %ebx
	subl	$12, %esp
	pushl	28(%esp)
	pushl	28(%esp)
	pushl	28(%esp)
	call	frexp@PLT
	addl	$24, %esp
	fadd	%st(0), %st
	popl	%ebx
	ret
	.size	mantissa, .-mantissa
	.p2align 4
	.globl	polar
	.type	polar, @function
polar:
	pushl	%ebx
	call	__x86.get_pc_thunk.bx
	addl	$_GLOBAL_OFFSET_TABLE_, %ebx
	subl	$8, %esp
	pushl	28(%esp)
	pushl	28(%esp)
	pushl	28(%esp)
	pushl	28(%esp)
	call	sincos@PLT
	addl	$24, %esp
	popl	%ebx
	ret
	.size	polar, .-polar
	.p2align 4
	.globl	minutes
	.type	minutes, @function
minutes:
	pushl	%ebx
	call	__x86.get_pc_thunk.bx
	addl	$_GLOBAL_OFFSET_TABLE_, %ebx
	subl	$16, %esp
	pushl	28(%esp)
	pushl	28(%esp)
	call	difftime@PLT
	flds	.LC2@GOTOFF(%ebx)
	addl	$24, %esp
	popl	%ebx
	fdivrp	%st, %st(1)
	ret
	.size	minutes, .-minutes
	.p2align 4
	.globl	grown
	.type	grown, @function
grown:
	pushl	%esi
	pushl	%ebx
	call	__x86.get_pc_thunk.bx
	addl	$_GLOBAL_OFFSET_TABLE_, %ebx
	subl	$20, %esp
	fldl	32(%esp)
	fstpl	(%esp)
	call	__errno_location@PLT
	subl	$8, %esp
	movl	$0, (%eax)
	movl	%eax, %esi
	pushl	12(%esp)
	pushl	12(%esp)
	call	exp@PLT
	addl	$16, %esp
	cmpl	$34, (%esi)
	je	.L19
.L17:
	movl	rescale@GOT(%ebx), %eax
	fstpl	32(%esp)
	movl	(%eax), %eax
	addl	$20, %esp
	popl	%ebx
	popl	%esi
	jmp	*%eax
	.p2align 4,,10
	.p2align 3
.L19:
	fstpl	8(%esp)
	subl	$8, %esp
	pushl	12(%esp)
	pushl	12(%esp)
	call	overflowed@PLT
	addl	$16, %esp
	fldl	8(%esp)
	jmp	.L17
	.size	grown, .-grown
	.p2align 4
	.globl	raised
	.type	raised, @function
raised:
	pushl	%esi
	pushl	%ebx
	call	__x86.get_pc_thunk.bx
	addl	$_GLOBAL_OFFSET_TABLE_, %ebx
	subl	$20, %esp
	fldl	32(%esp)
	fstpl	(%esp)
	call	__errno_location@PLT
	movl	$0, (%eax)
	movl	%eax, %esi
	pushl	44(%esp)
	pushl	44(%esp)
	pushl	12(%esp)
	pushl	12(%esp)
	call	pow@PLT
	addl	$16, %esp
	cmpl	$34, (%esi)
	je	.L23
.L21:
	movl	rescale@GOT(%ebx), %eax
	fstpl	32(%esp)
	movl	(%eax), %eax
	addl	$20, %esp
	popl	%ebx
	popl	%esi
	jmp	*%eax
	.p2align 4,,10
	.p2align 3
.L23:
	fstpl	8(%esp)
	subl	$8, %esp
	pushl	12(%esp)
	pushl	12(%esp)
	call	overflowed@PLT
	addl	$16, %esp
	fldl	8(%esp)
	jmp	.L21
	.size	raised, .-raised
	.section	.rodata.cst4,"aM",@progbits,4
	.align 4
.LC1:
	.long	1101004800
	.align 4
.LC2:
	.long	1114636288
	.section	.text.__x86.get_pc_thunk.bx,"axG",@progbits,__x86.get_pc_thunk.bx,comdat
	.globl	__x86.get_pc_thunk.bx
	.hidden	__x86.get_pc_thunk.bx
	.type	__x86.get_pc_thunk.bx, @function
__x86.get_pc_thunk.bx:
	movl	(%esp), %ebx
	ret
	.ident	"GCC: (Debian 12.2.0-14+deb12u1) 12.2.0"
	.section	.note.GNU-stack,"",@progbits
