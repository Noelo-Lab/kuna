	.file	"latereads.c"
	.text
	.globl	twice
	.type	twice, @function
twice:
	endbr64
	pushq	%r14
	pushq	%rbx
	subq	$8, %rsp
	movq	%xmm0, %r14
	call	sin@PLT
	movq	%xmm0, %rbx
	movapd	%xmm0, %xmm1
	call	use2@PLT
	movq	%r14, %xmm0
	movq	%rbx, %xmm2
	addsd	%xmm2, %xmm0
	addq	$8, %rsp
	popq	%rbx
	popq	%r14
	ret
	.size	twice, .-twice
	.globl	second
	.type	second, @function
second:
	endbr64
	pushq	%rbp
	pushq	%rbx
	subq	$8, %rsp
	movq	%xmm1, %rbp
	call	tan@PLT
	movq	%xmm0, %rbx
	movapd	%xmm0, %xmm1
	movq	%rbp, %xmm0
	call	use2@PLT
	movq	%rbx, %xmm0
	addq	$8, %rsp
	popq	%rbx
	popq	%rbp
	ret
	.size	second, .-second
	.globl	reloaded
	.type	reloaded, @function
reloaded:
	endbr64
	pushq	%r14
	pushq	%rbx
	subq	$8, %rsp
	movq	%xmm0, %r14
	call	fetch@PLT
	movq	%xmm0, %rbx
	movapd	%xmm0, %xmm1
	movq	%r14, %xmm0
	call	use2@PLT
	movq	%rbx, %xmm0
	movq	%r14, %xmm2
	addsd	%xmm2, %xmm0
	addq	$8, %rsp
	popq	%rbx
	popq	%r14
	ret
	.size	reloaded, .-reloaded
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
