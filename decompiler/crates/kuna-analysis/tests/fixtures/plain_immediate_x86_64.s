# llvm-mc -triple=x86_64 -filetype=obj plain_immediate_x86_64.s -o p.o
# ld.lld -shared -Bsymbolic -z max-page-size=0x1000 -Ttext=0x10000 p.o -o plain_immediate_x86_64.so
#
# A position-independent image whose first function lies at 0x10000. `keep_tag`
# and `keep_number` hand `keep` the plain numbers 0x10000 and 0x10010, where
# `callback` and `keep` happen to start; `keep_callback` hands it the address.
	.text
	.globl	callback
	.type	callback, @function
callback:
	leal	1(%rdi), %eax
	retq
	.size	callback, .-callback

	.p2align	4
	.hidden	keep
	.globl	keep
	.type	keep, @function
keep:
	movq	%rsi, (%rdi)
	retq
	.size	keep, .-keep

	.p2align	4
	.globl	keep_tag
	.type	keep_tag, @function
keep_tag:
	movl	$0x10000, %esi
	jmp	keep
	.size	keep_tag, .-keep_tag

	.p2align	4
	.globl	keep_number
	.type	keep_number, @function
keep_number:
	movl	$0x10010, %esi
	jmp	keep
	.size	keep_number, .-keep_number

	.p2align	4
	.globl	keep_callback
	.type	keep_callback, @function
keep_callback:
	leaq	callback(%rip), %rsi
	jmp	keep
	.size	keep_callback, .-keep_callback

	.section	.note.GNU-stack,"",@progbits
