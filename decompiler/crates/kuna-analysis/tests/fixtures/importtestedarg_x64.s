// importtestedarg: calls to undeclared imports (ext0, ext1, ext2, elapsed: no
// libc row, no symbol prototype) whose argument registers the caller also tests,
// and readers of the double an undeclared dval returns.
// Assembled and linked with GNU binutils 2.38:
//     as importtestedarg_x64.s -o t.o && ld -shared t.o -o importtestedarg_x64.so
	.file	"importtestedarg_x64.s"
	.text

// clang -O2: int newer(const long *s, const long *r)
//     { if (s[0] == r[0] && s[1] == r[1]) return 0; return elapsed(s[0], r[0]) > 0.0; }
// Both arguments are loaded into rdi/rsi, compared, then passed.
	.globl	newer
	.type	newer, @function
newer:
	pushq	%r14
	pushq	%rbx
	pushq	%rax
	movq	%rsi, %r14
	movq	%rdi, %rbx
	movq	(%rdi), %rdi
	movq	(%rsi), %rsi
	cmpq	%rsi, %rdi
	jne	.Lnewer_call
	movq	8(%rbx), %rcx
	xorl	%eax, %eax
	cmpq	8(%r14), %rcx
	je	.Lnewer_ret
.Lnewer_call:
	call	elapsed@PLT
	xorpd	%xmm1, %xmm1
	xorl	%eax, %eax
	ucomisd	%xmm1, %xmm0
	seta	%al
.Lnewer_ret:
	addq	$8, %rsp
	popq	%rbx
	popq	%r14
	ret
	.size	newer, .-newer

// gcc -O2: double later(const long *s, const long *r)
//     { if (s[0] == r[0]) return 0.0; return elapsed(s[0], r[0]) + (double)s[1]; }
// The result is moved whole (`movapd`), so the caller's xmm0 range is 16 bytes.
	.globl	later
	.type	later, @function
later:
	pushq	%rbx
	movq	8(%rdi), %rbx
	movq	(%rdi), %rdi
	movq	(%rsi), %rsi
	cmpq	%rsi, %rdi
	je	.Llater_zero
	call	elapsed@PLT
	movapd	%xmm0, %xmm1
	pxor	%xmm0, %xmm0
	cvtsi2sdq	%rbx, %xmm0
	addsd	%xmm1, %xmm0
	popq	%rbx
	ret
.Llater_zero:
	pxor	%xmm0, %xmm0
	popq	%rbx
	ret
	.size	later, .-later

// int zeroed(const long *s, const long *r) { if (*s == *r) return 0; return elapsed(*s, *r) > 0.0; }
// clang hoists the `return 0` into eax before the compare, so eax is 0 at the call.
	.globl	zeroed
	.type	zeroed, @function
zeroed:
	pushq	%rax
	movq	(%rdi), %rdi
	movq	(%rsi), %rsi
	xorl	%eax, %eax
	cmpq	%rsi, %rdi
	je	.Lzeroed_ret
	call	elapsed@PLT
	xorpd	%xmm1, %xmm1
	xorl	%eax, %eax
	ucomisd	%xmm1, %xmm0
	seta	%al
.Lzeroed_ret:
	popq	%rcx
	ret
	.size	zeroed, .-zeroed

// void single(struct node *n) { if (n->next) ext1(n->next); }
	.globl	single
	.type	single, @function
single:
	movq	8(%rdi), %rdi
	testq	%rdi, %rdi
	je	.Lsingle_ret
	jmp	ext1@PLT
.Lsingle_ret:
	ret
	.size	single, .-single

// Control: the tested value is also stored, so it is not only tested and passed.
	.globl	stored
	.type	stored, @function
stored:
	pushq	%rax
	movq	(%rdi), %rdi
	movq	%rdi, sink(%rip)
	testq	%rdi, %rdi
	je	.Lstored_ret
	call	ext0@PLT
.Lstored_ret:
	popq	%rax
	ret
	.size	stored, .-stored

// Control: the tested value is returned on the other path.
	.globl	returned
	.type	returned, @function
returned:
	pushq	%rbx
	movq	(%rdi), %rdi
	testq	%rdi, %rdi
	jne	.Lreturned_val
	call	ext0@PLT
	xorl	%eax, %eax
	popq	%rbx
	ret
.Lreturned_val:
	movq	%rdi, %rax
	popq	%rbx
	ret
	.size	returned, .-returned

// Control: the tested value reaches two imports, one on each path, so neither
// call alone can claim it, whichever is settled first.
	.globl	other
	.type	other, @function
other:
	pushq	%rax
	movq	(%rdi), %rdi
	cmpq	$5, %rdi
	jg	.Lother_use
	call	ext0@PLT
	popq	%rax
	ret
.Lother_use:
	popq	%rax
	jmp	ext1@PLT
	.size	other, .-other

// Control: the caller's own incoming rdi is tested; nothing says ext0 takes it.
	.globl	incoming
	.type	incoming, @function
incoming:
	pushq	%rax
	testq	%rdi, %rdi
	je	.Lincoming_ret
	call	ext0@PLT
.Lincoming_ret:
	popq	%rax
	ret
	.size	incoming, .-incoming

// Control: only rsi is loaded and tested; rdi still holds the caller's own
// argument, so taking rsi would also claim rdi.
	.globl	gap
	.type	gap, @function
gap:
	pushq	%rax
	movq	(%rdi), %rsi
	testq	%rsi, %rsi
	je	.Lgap_ret
	call	ext2@PLT
.Lgap_ret:
	popq	%rax
	ret
	.size	gap, .-gap

	.bss
	.local	sink
	.align	8
sink:
	.zero	8

	.text

// gcc -O2: double half(void) { return dval() * 0.5; }
// Reads the low lane of xmm0, so decompile-all recovers dval returning a double.
	.globl	half
	.type	half, @function
half:
	subq	$8, %rsp
	call	dval@PLT
	mulsd	.Lhalf(%rip), %xmm0
	addq	$8, %rsp
	ret
	.size	half, .-half

// clang -O2: unsigned long bits(void)
//     { double r = dval(); unsigned long a; memcpy(&a, &r, sizeof a); return __builtin_bswap64(a); }
// `movq %xmm0,%rax` reads all of xmm0, and `bswap` keeps the double's bits as an integer.
	.globl	bits
	.type	bits, @function
bits:
	pushq	%rax
	call	dval@PLT
	movq	%xmm0, %rax
	bswapq	%rax
	popq	%rcx
	ret
	.size	bits, .-bits

// clang -O2: unsigned long magnitude(unsigned long v)
//     { double r; if (use_bits) memcpy(&r, &v, sizeof r); else r = dval();
//       unsigned long a; memcpy(&a, &r, sizeof a); return a & ~(1UL << 63); }
// The double joins integer bits in xmm0, and the join's bits are kept as an integer.
	.globl	magnitude
	.type	magnitude, @function
magnitude:
	pushq	%rax
	cmpl	$0, use_bits(%rip)
	jne	.Lmag_bits
	call	dval@PLT
	jmp	.Lmag_join
.Lmag_bits:
	movq	%rdi, %xmm0
.Lmag_join:
	movq	%xmm0, %rax
	btrq	$63, %rax
	popq	%rcx
	ret
	.size	magnitude, .-magnitude

	.section	.rodata
	.align	8
.Lhalf:
	.long	0
	.long	1071644672

	.data
	.align	4
use_bits:
	.long	0
	.section	.note.GNU-stack,"",@progbits
