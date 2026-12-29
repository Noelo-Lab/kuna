// callargs_vecpiece_x86_64: a double handed on as the low half of whole xmm
// registers.
//
// ratio(x, num) is libtiff DoubleToRational's shape: it copies its incoming
// double aside with `movapd %xmm0,%xmm7`, compares it against `pxor
// %xmm0,%xmm0`, and hands it back in xmm0 with `movapd %xmm7,%xmm0` before
// calling gcd(x, 0, 1). pxor reads all of xmm0, so heritage takes the
// incoming xmm0 whole and the slot gcd states, XMM0_Qa, reaches the call as
// the low half of a PIECE of copies of it. Followed by its bytes, it is
// ratio's own double: gcd(a0,0,1).
	.text
	.globl	gcd
	.protected	gcd
	.type	gcd,@function
gcd:
	cvttsd2si	%xmm0, %rax
	addl	%edi, %eax
	addl	%esi, %eax
	ret
	.size	gcd, .-gcd

	.globl	ratio
	.protected	ratio
	.type	ratio,@function
ratio:
	pushq	%rbx
	movapd	%xmm0, %xmm7
	pxor	%xmm0, %xmm0
	movq	%rdi, %rbx
	comisd	%xmm0, %xmm7
	jb	1f
	movl	$1, %esi
	xorl	%edi, %edi
	movapd	%xmm7, %xmm0
	call	gcd
	movl	%eax, (%rbx)
	popq	%rbx
	ret
1:	movl	$0, (%rbx)
	popq	%rbx
	ret
	.size	ratio, .-ratio
