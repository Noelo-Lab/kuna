// x86-64, outside the targets copiedconst serves: GCC 15.2 -O0 -fomit-frame-pointer -fPIC
// -fno-asynchronous-unwind-tables -fcf-protection=none for
//     extern int open(const char *, int, ...); extern int h;
//     int opened(int a) { return open("f", h); }
// It stages the literal's address through rdx, a free argument register.
	.text
	.section	.rodata
.LC0:
	.string	"f"
	.text
	.globl	opened
	.type	opened, @function
opened:
	subq	$24, %rsp
	movl	%edi, 12(%rsp)
	movq	h@GOTPCREL(%rip), %rax
	movl	(%rax), %eax
	leaq	.LC0(%rip), %rdx
	movl	%eax, %esi
	movq	%rdx, %rdi
	movl	$0, %eax
	call	open@PLT
	addq	$24, %rsp
	ret
	.size	opened, .-opened
	.section	.note.GNU-stack,"",@progbits
