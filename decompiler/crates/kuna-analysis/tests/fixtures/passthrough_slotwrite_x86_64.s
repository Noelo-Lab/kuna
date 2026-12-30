# gcc -O2 shapes that write a whole xmm register before a call reads its XMM0_Qa slot.
	.text
	.p2align 4
	.type	ly, @function
ly:
	mulsd	.LC0(%rip), %xmm0
	cvttsd2si	%xmm0, %eax
	addl	%edi, %eax
	ret
	.size	ly, .-ly
	.globl	from_float
	.type	from_float, @function
from_float:
	subq	$8, %rsp
	pxor	%xmm0, %xmm0
	cvtss2sd	4(%rdi), %xmm0
	movl	%esi, %edi
	call	ly
	addq	$8, %rsp
	addl	$1, %eax
	ret
	.size	from_float, .-from_float
	.globl	from_int
	.type	from_int, @function
from_int:
	subq	$8, %rsp
	pxor	%xmm0, %xmm0
	cvtsi2sdl	4(%rdi), %xmm0
	movl	$3, %edi
	call	ly
	addq	$8, %rsp
	addl	$1, %eax
	ret
	.size	from_int, .-from_int
	.globl	from_bits
	.type	from_bits, @function
from_bits:
	subq	$8, %rsp
	movq	(%rdi), %rax
	movq	%rax, %xmm0
	movl	$5, %edi
	call	ly
	addq	$8, %rsp
	addl	$2, %eax
	ret
	.size	from_bits, .-from_bits
	.globl	shuffle
	.type	shuffle, @function
shuffle:
	subq	$8, %rsp
	movapd	%xmm1, %xmm0
	call	ly
	addq	$8, %rsp
	ret
	.size	shuffle, .-shuffle
	.section	.rodata.cst8,"aM",@progbits,8
	.align 8
.LC0:
	.long	0
	.long	1078984704
	.section	.note.GNU-stack,"",@progbits
