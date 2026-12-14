# gotimports.c, GCC 11.4: gcc -O2 -fPIC -fno-plt -fno-builtin -fno-asynchronous-unwind-tables -S
# Linked with no libraries, so every import stays undefined and is called through its GOT slot.
	.file	"gotimports.c"
	.text
	.p2align 4
	.globl	later
	.type	later, @function
later:
	endbr64
	pushq	%rbx
	movq	%rdi, %rbx
	movq	(%rsi), %rsi
	pxor	%xmm0, %xmm0
	movq	(%rdi), %rdi
	cmpq	%rsi, %rdi
	je	.L1
	call	*elapsed@GOTPCREL(%rip)
	movapd	%xmm0, %xmm1
	pxor	%xmm0, %xmm0
	cvtsi2sdq	8(%rbx), %xmm0
	addsd	%xmm1, %xmm0
.L1:
	popq	%rbx
	ret
	.size	later, .-later
	.p2align 4
	.globl	scaled_fmod
	.type	scaled_fmod, @function
scaled_fmod:
	endbr64
	subq	$8, %rsp
	call	*fmod@GOTPCREL(%rip)
	addq	$8, %rsp
	addsd	%xmm0, %xmm0
	ret
	.size	scaled_fmod, .-scaled_fmod
	.p2align 4
	.globl	minutes
	.type	minutes, @function
minutes:
	endbr64
	subq	$8, %rsp
	call	*difftime@GOTPCREL(%rip)
	divsd	.LC1(%rip), %xmm0
	addq	$8, %rsp
	ret
	.size	minutes, .-minutes
	.p2align 4
	.globl	twice
	.type	twice, @function
twice:
	endbr64
	subq	$8, %rsp
	movl	$64, %ecx
	xorl	%edx, %edx
	movl	$64, %esi
	call	*ext4@GOTPCREL(%rip)
	movl	$1, %eax
	addq	$8, %rsp
	ret
	.size	twice, .-twice
	.section	.rodata.cst8,"aM",@progbits,8
	.align 8
.LC1:
	.long	0
	.long	1078853632
	.ident	"GCC: (Ubuntu 11.4.0-1ubuntu1~22.04.4) 11.4.0"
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
