# passthrough_storeonly_x86_64: the libtiff TIFFWriteDirectoryTagData shape.
# put takes eight arguments (two on the stack), so its recovered list fills
# the register file and is no arity claim; it uses r8 only by storing r8w into
# the record rdx points at; and its body is longer than the bounded entry walk
# reads (200 nops), so a caller asks its first heritage what it reads.
# put_empty forwards rdi, rsi and rdx untouched and passes constants after
# them, two of them on the stack.
	.text
	.globl	put
	.type	put,@function
put:
	movq	8(%rsp), %rax
	addq	16(%rsp), %rax
	addq	%rdi, %rax
	addq	%rsi, %rax
	addq	%rcx, %rax
	addq	%r9, %rax
	movw	%r8w, 2(%rdx)
	.rept	200
	nop
	.endr
	ret
	.size	put, .-put

	.globl	put_empty
	.type	put_empty,@function
put_empty:
	pushq	$0
	movzwl	%cx, %ecx
	xorl	%r9d, %r9d
	xorl	%r8d, %r8d
	pushq	$0
	call	put
	addq	$16, %rsp
	ret
	.size	put_empty, .-put_empty
