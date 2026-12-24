// callargs_cmov_x86_64: a callee that selects its pointer with a cmov.
//
// pick_and_sink(p, q, c) is `if (c) p = q; g += *p; sink(p);`, which gcc -O2
// compiles to `test %edx,%edx; cmovne %rsi,%rdi` (corpus.x86_64.O2's
// free_one_of). cmov lifts to `CBRANCH inst_next` and then the write of rdi, so
// rdi still holds the caller's value on the path that takes the branch and is
// read at `movsbl (%rdi)`. The entry walk handed that branch the registers
// written after it, proved rdi dead, and the caller's rdi -- the result of an
// earlier call -- was dropped from the call: `pick_and_sink(v2,a0)` bound make's
// second result to p.
	.text
	.globl	make
	.protected	make
	.type	make,@function
make:
	lea	buf(%rip), %rax
	add	%rdi, %rax
	ret
	.size	make, .-make

	.globl	sink
	.protected	sink
	.type	sink,@function
sink:
	movb	$0, (%rdi)
	ret
	.size	sink, .-sink

	.globl	pick_and_sink
	.protected	pick_and_sink
	.type	pick_and_sink,@function
pick_and_sink:
	testl	%edx, %edx
	cmovneq	%rsi, %rdi
	movsbl	(%rdi), %eax
	movl	g(%rip), %edx
	addl	%edx, %eax
	movl	%eax, g(%rip)
	jmp	sink
	.size	pick_and_sink, .-pick_and_sink

	.globl	caller
	.protected	caller
	.type	caller,@function
caller:
	pushq	%r12
	movl	%edi, %r12d
	movl	$16, %edi
	pushq	%rbp
	pushq	%rbx
	call	make
	movl	$32, %edi
	movq	%rax, %rbp
	call	make
	movq	%rax, %rbx
	movb	%r12b, (%rax)
	movq	%rax, %rsi
	movl	%r12d, %edx
	movq	%rbp, %rdi
	movb	%r12b, (%rbp)
	call	pick_and_sink
	movsbl	(%rbx), %eax
	popq	%rbx
	popq	%rbp
	popq	%r12
	ret
	.size	caller, .-caller

	.bss
	.align	8
buf:	.zero	64
g:	.zero	4
