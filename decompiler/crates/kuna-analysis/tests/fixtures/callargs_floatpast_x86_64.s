// callargs_floatpast_x86_64: a double the caller writes into xmm0 for a call
// whose callee leaves xmm0 alone.
//
// jansson pack's shape: load_all loads each double's bits into rbp, calls mk
// with xmm0 zeroed, then `movq %rbp,%xmm0` for setv(obj, v). setv stores the
// double and never writes xmm0, so the value lives on past the call into the
// loop's merge, and the call is not its one use: trial scoring left xmm0 out,
// and the stated list then refused the pointer in front of nothing,
// `setv()`. setv's statement names xmm0 and its body reads it, so the call
// passes both: setv(v,v1).
	.text
	.globl	setv
	.protected	setv
	.type	setv,@function
setv:
	movsd	%xmm0, (%rdi)
	xorl	%eax, %eax
	ret
	.size	setv, .-setv

	.globl	mk
	.protected	mk
	.type	mk,@function
mk:
	leaq	8(%rdi), %rax
	ret
	.size	mk, .-mk

	.globl	load_all
	.protected	load_all
	.type	load_all,@function
load_all:
	pushq	%r13
	pushq	%r12
	pushq	%rbp
	pushq	%rbx
	subq	$8, %rsp
	movq	%rdi, %r12
	movq	%rsi, %r13
	movl	%edx, %ebx
1:	testl	%ebx, %ebx
	jle	2f
	movq	(%r12), %rbp
	pxor	%xmm0, %xmm0
	movq	(%r13), %rdi
	call	mk
	movq	%rbp, %xmm0
	movq	%rax, %rdi
	call	setv
	addq	$8, %r12
	addq	$8, %r13
	subl	$1, %ebx
	jmp	1b
2:	addq	$8, %rsp
	popq	%rbx
	popq	%rbp
	popq	%r12
	popq	%r13
	ret
	.size	load_all, .-load_all
