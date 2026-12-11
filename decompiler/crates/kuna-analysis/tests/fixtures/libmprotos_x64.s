	.file	"libmprotos.c"
	.text
	.p2align 4
	.globl	scaled_fmod
	.type	scaled_fmod, @function
scaled_fmod:
	endbr64
	subq	$8, %rsp
	call	fmod@PLT
	addsd	.LC0(%rip), %xmm0
	addq	$8, %rsp
	ret
	.size	scaled_fmod, .-scaled_fmod
	.p2align 4
	.globl	decibels
	.type	decibels, @function
decibels:
	endbr64
	subq	$8, %rsp
	call	log10@PLT
	mulsd	.LC1(%rip), %xmm0
	addq	$8, %rsp
	ret
	.size	decibels, .-decibels
	.p2align 4
	.globl	scaled_fmodf
	.type	scaled_fmodf, @function
scaled_fmodf:
	endbr64
	subq	$8, %rsp
	call	fmodf@PLT
	addss	.LC2(%rip), %xmm0
	addq	$8, %rsp
	ret
	.size	scaled_fmodf, .-scaled_fmodf
	.p2align 4
	.globl	nearest
	.type	nearest, @function
nearest:
	endbr64
	subq	$8, %rsp
	call	lround@PLT
	addq	$8, %rsp
	addq	$1, %rax
	ret
	.size	nearest, .-nearest
	.p2align 4
	.globl	mantissa
	.type	mantissa, @function
mantissa:
	endbr64
	subq	$8, %rsp
	call	frexp@PLT
	addq	$8, %rsp
	addsd	%xmm0, %xmm0
	ret
	.size	mantissa, .-mantissa
	.p2align 4
	.globl	polar
	.type	polar, @function
polar:
	endbr64
	jmp	sincos@PLT
	.size	polar, .-polar
	.p2align 4
	.globl	minutes
	.type	minutes, @function
minutes:
	endbr64
	subq	$8, %rsp
	call	difftime@PLT
	divsd	.LC3(%rip), %xmm0
	addq	$8, %rsp
	ret
	.size	minutes, .-minutes
	.p2align 4
	.globl	grown
	.type	grown, @function
grown:
	endbr64
	pushq	%r14
	movq	%xmm0, %r14
	pushq	%rbx
	subq	$24, %rsp
	call	__errno_location@PLT
	movq	%r14, %xmm0
	movl	$0, (%rax)
	movq	%rax, %rbx
	call	exp@PLT
	cmpl	$34, (%rbx)
	movapd	%xmm0, %xmm1
	je	.L18
.L16:
	movq	rescale@GOTPCREL(%rip), %rax
	movapd	%xmm1, %xmm0
	movq	(%rax), %rax
	addq	$24, %rsp
	popq	%rbx
	popq	%r14
	jmp	*%rax
	.p2align 4,,10
	.p2align 3
.L18:
	movsd	%xmm0, 8(%rsp)
	movq	%r14, %xmm0
	call	overflowed@PLT
	movsd	8(%rsp), %xmm1
	jmp	.L16
	.size	grown, .-grown
	.p2align 4
	.globl	raised
	.type	raised, @function
raised:
	endbr64
	pushq	%r14
	movq	%xmm0, %r14
	pushq	%rbx
	subq	$24, %rsp
	movsd	%xmm1, 8(%rsp)
	call	__errno_location@PLT
	movsd	8(%rsp), %xmm1
	movq	%r14, %xmm0
	movl	$0, (%rax)
	movq	%rax, %rbx
	call	pow@PLT
	cmpl	$34, (%rbx)
	movapd	%xmm0, %xmm1
	je	.L22
.L20:
	movq	rescale@GOTPCREL(%rip), %rax
	movapd	%xmm1, %xmm0
	movq	(%rax), %rax
	addq	$24, %rsp
	popq	%rbx
	popq	%r14
	jmp	*%rax
	.p2align 4,,10
	.p2align 3
.L22:
	movsd	%xmm0, 8(%rsp)
	movq	%r14, %xmm0
	call	overflowed@PLT
	movsd	8(%rsp), %xmm1
	jmp	.L20
	.size	raised, .-raised
	.section	.rodata.cst8,"aM",@progbits,8
	.align 8
.LC0:
	.long	0
	.long	1072693248
	.align 8
.LC1:
	.long	0
	.long	1077149696
	.section	.rodata.cst4,"aM",@progbits,4
	.align 4
.LC2:
	.long	1065353216
	.section	.rodata.cst8
	.align 8
.LC3:
	.long	0
	.long	1078853632
	.ident	"GCC: (Ubuntu 11.4.0-1ubuntu1~22.04.3) 11.4.0"
	.section	.note.GNU-stack,"",@progbits
	.section	.note.gnu.property,"a"
	.align 8
	.long	1f - 0f
	.long	4f - 1f
	.long	5
0:
	.string	"GNU"
1:
	.align 8
	.long	0xc0000002
	.long	3f - 2f
2:
	.long	0x3
3:
	.align 8
4:
