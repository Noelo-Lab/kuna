# gcc -O2 shape of libtiff's TIFFErrorExtR: three named parameters, the va_list
# initialised before each of two handler calls, and rcx left holding the
# register save area at the second call.
#   void report(void *ctx, const char *module, const char *fmt, ...)
#   void warn_value(void *ctx, double v)  { report(ctx, "m", "%f", v); }
#   void warn_code(void *ctx, int c)      { report(ctx, "m", "%d", c); }
	.text
	.globl	report
	.type	report, @function
report:
	pushq	%r12
	movq	%rdx, %r12
	pushq	%rbp
	movq	%rsi, %rbp
	pushq	%rbx
	movq	%rdi, %rbx
	subq	$0xd0, %rsp
	movq	%rcx, 0x38(%rsp)
	movq	%r8, 0x40(%rsp)
	movq	%r9, 0x48(%rsp)
	testb	%al, %al
	je	1f
	movaps	%xmm0, 0x50(%rsp)
	movaps	%xmm1, 0x60(%rsp)
	movaps	%xmm2, 0x70(%rsp)
	movaps	%xmm3, 0x80(%rsp)
	movaps	%xmm4, 0x90(%rsp)
	movaps	%xmm5, 0xa0(%rsp)
	movaps	%xmm6, 0xb0(%rsp)
	movaps	%xmm7, 0xc0(%rsp)
1:
	leaq	handler(%rip), %rax
	cmpq	$0x0, (%rax)
	je	2f
	leaq	0xf0(%rsp), %rcx
	leaq	0x8(%rsp), %rdx
	movq	%r12, %rsi
	movq	%rbp, %rdi
	movq	%rcx, 0x10(%rsp)
	leaq	0x20(%rsp), %rcx
	movl	$0x18, 0x8(%rsp)
	movl	$0x30, 0xc(%rsp)
	movq	%rcx, 0x18(%rsp)
	callq	*(%rax)
2:
	leaq	handler_ext(%rip), %rax
	cmpq	$0x0, (%rax)
	je	3f
	leaq	0xf0(%rsp), %rdi
	leaq	0x20(%rsp), %rcx
	movq	(%rax), %rax
	movl	$0x18, 0x8(%rsp)
	movl	$0x30, 0xc(%rsp)
	movq	%rdi, 0x10(%rsp)
	movq	%rcx, 0x18(%rsp)
	leaq	0x8(%rsp), %rcx
	movq	%r12, %rdx
	movq	%rbp, %rsi
	movq	%rbx, %rdi
	callq	*%rax
3:
	addq	$0xd0, %rsp
	popq	%rbx
	popq	%rbp
	popq	%r12
	ret
	.size	report, .-report
	.globl	warn_value
	.type	warn_value, @function
warn_value:
	subq	$8, %rsp
	leaq	.LCf(%rip), %rdx
	leaq	.LCm(%rip), %rsi
	movl	$1, %eax
	call	report
	addq	$8, %rsp
	ret
	.size	warn_value, .-warn_value
	.globl	warn_code
	.type	warn_code, @function
warn_code:
	movl	%esi, %ecx
	leaq	.LCd(%rip), %rdx
	leaq	.LCm(%rip), %rsi
	xorl	%eax, %eax
	jmp	report
	.size	warn_code, .-warn_code
	.section	.rodata.str1.1,"aMS",@progbits,1
.LCm:	.string	"m"
.LCf:	.string	"%f"
.LCd:	.string	"%d"
	.bss
	.align 8
	.type	handler, @object
	.size	handler, 8
handler:	.zero	8
	.type	handler_ext, @object
	.size	handler_ext, 8
handler_ext:	.zero	8
	.section	.note.GNU-stack,"",@progbits
