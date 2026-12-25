# llvm-mc -triple=x86_64 -filetype=obj widestore_x86_64.s -o w.o
# ld.lld -shared -Bsymbolic -z max-page-size=0x1000 -Ttext=0x10000 w.o -o widestore_x86_64.so
# 16-byte stores through a pointer, each zeroed with `pxor` or written by
# `aesenc`: the pointer's type is an array, which C cannot assign.
	.text

# b[0] = 0; the 16 bytes at b + 8 = 0
	.globl	clear_words
	.type	clear_words,@function
clear_words:
	pxor	%xmm0, %xmm0
	movq	$0, (%rdi)
	movups	%xmm0, 8(%rdi)
	retq
	.size	clear_words, .-clear_words

# do { 16 bytes at p = 0; p += 16; } while (p != end)
	.p2align	4
	.globl	clear_range
	.type	clear_range,@function
clear_range:
	pxor	%xmm0, %xmm0
1:	movups	%xmm0, (%rdi)
	addq	$16, %rdi
	cmpq	%rsi, %rdi
	jne	1b
	retq
	.size	clear_range, .-clear_range

# one computed value stored twice, so it lives in a variable
	.p2align	4
	.globl	store_twice
	.type	store_twice,@function
store_twice:
	movdqu	(%rsi), %xmm0
	aesenc	%xmm1, %xmm0
	movups	%xmm0, (%rdi)
	movups	%xmm0, (%rdx)
	retq
	.size	store_twice, .-store_twice

# one computed value stored once: it has no address
	.p2align	4
	.globl	store_once
	.type	store_once,@function
store_once:
	movdqu	(%rsi), %xmm0
	aesenc	%xmm1, %xmm0
	movups	%xmm0, (%rdi)
	retq
	.size	store_once, .-store_once
