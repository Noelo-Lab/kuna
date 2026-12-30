// varargsave_namedstackread_x86_64.s with g an int: f7 reads it with
// `movslq 224(%rsp), %rax`, and the calls store 7 as four bytes. The
// recovered prototype holds g at stack:8 as four bytes, which take the whole
// eight-byte stack slot, so the named list is whole.
//   static long f7(long a, ..., long f, int g, ...)
//   long call7(long q)  { return f7(q, 2, 3, 4, 5, 6, 7, 2.5, 9L); }
//   long call7i(long q) { return f7(q, 2, 3, 4, 5, 6, 7, 9L); }
	.text
	.p2align 4
	.hidden	f7
	.globl	f7
	.type	f7,@function
f7:
	subq	$216, %rsp
	testb	%al, %al
	je	.L2
	movaps	%xmm0, 80(%rsp)
	movaps	%xmm1, 96(%rsp)
	movaps	%xmm2, 112(%rsp)
	movaps	%xmm3, 128(%rsp)
	movaps	%xmm4, 144(%rsp)
	movaps	%xmm5, 160(%rsp)
	movaps	%xmm6, 176(%rsp)
	movaps	%xmm7, 192(%rsp)
.L2:
	leaq	232(%rsp), %rax
	addq	%rsi, %rdi
	movl	$48, 8(%rsp)
	movq	%rax, 16(%rsp)
	leaq	32(%rsp), %rax
	addq	%rdx, %rdi
	movq	%rax, 24(%rsp)
	addq	%rcx, %rdi
	movl	$48, 12(%rsp)
	addq	%r8, %rdi
	leaq	8(%rsp), %rsi
	addq	%r9, %rdi
	movslq	224(%rsp), %rax
	addq	%rax, %rdi
	call	vsink
	addq	$216, %rsp
	ret
	.size	f7, .-f7

// f7(q, 2, 3, 4, 5, 6, 7, 2.5, 9L): one double and one long past the named list
	.p2align 4
	.globl	call7
	.type	call7,@function
call7:
	subq	$24, %rsp
	movsd	.LC0(%rip), %xmm0
	movq	$9, 8(%rsp)
	movl	$7, (%rsp)
	movl	$6, %r9d
	movl	$5, %r8d
	movl	$4, %ecx
	movl	$3, %edx
	movl	$2, %esi
	movl	$1, %eax
	call	f7
	addq	$24, %rsp
	ret
	.size	call7, .-call7

// f7(q, 2, 3, 4, 5, 6, 7, 9L): no double
	.p2align 4
	.globl	call7i
	.type	call7i,@function
call7i:
	subq	$24, %rsp
	movq	$9, 8(%rsp)
	movl	$7, (%rsp)
	movl	$6, %r9d
	movl	$5, %r8d
	movl	$4, %ecx
	movl	$3, %edx
	movl	$2, %esi
	xorl	%eax, %eax
	call	f7
	addq	$24, %rsp
	ret
	.size	call7i, .-call7i

	.section	.rodata.cst8,"aM",@progbits,8
	.p2align 3
.LC0:
	.long	0
	.long	1074003968
	.section	.note.GNU-stack,"",@progbits
