// callargs_x8leftover_aarch64: a value left in x8 at a call whose callee
// returns nothing through it.
//
// x8 is AArch64's indirect result register, the cspec's hidden-return entry,
// and an ordinary scratch register: musl's static_init_tls reaches __copy_tls
// with the mmap syscall number still in x8, and its vsnprintf callers with a
// va_list word there. copy_out (musl's __copy_tls) hands that x8 to cp (musl's
// memcpy) untouched, and cp writes x8 before it reads it, so neither takes it:
// leftover's first call drops x8 and passes only the pointer, `copy_out(a0)`.
// hand_off jumps through a pointer the entry walk cannot follow with x8
// untouched, so nothing shows what x8 is there: the second call refuses it,
// with a warning, and the call's list is incomplete.
	.text
	.globl	cp
	.protected	cp
	.type	cp,%function
cp:
	cbz	x2, 1f
	ldr	x8, [x1]
	str	x8, [x0]
1:	ret
	.size	cp, .-cp

	.globl	copy_out
	.protected	copy_out
	.type	copy_out,%function
copy_out:
	stp	x29, x30, [sp, #-16]!
	mov	x29, sp
	mov	x1, x0
	add	x0, x0, #8
	mov	x2, #16
	bl	cp
	ldp	x29, x30, [sp], #16
	ret
	.size	copy_out, .-copy_out

	.globl	hand_off
	.protected	hand_off
	.type	hand_off,%function
hand_off:
	ldr	x9, [x0]
	br	x9
	.size	hand_off, .-hand_off

	.globl	leftover
	.protected	leftover
	.type	leftover,%function
leftover:
	stp	x29, x30, [sp, #-32]!
	mov	x29, sp
	str	x19, [sp, #16]
	mov	x19, x0
	ldr	x8, [x0, #8]
	bl	copy_out
	mov	x0, x19
	ldr	x8, [x19, #16]
	bl	hand_off
	ldr	x19, [sp, #16]
	ldp	x29, x30, [sp], #32
	ret
	.size	leftover, .-leftover
