// callargs_xr_aarch64: AArch64's indirect result register x8 at a call.
//
// use_big's call to big_make passes the address of a stack struct in x8, and
// big_make writes its result through that x8: x8 is the result location, the
// cspec's hidden-return entry, which big_make's recovery states as its first
// parameter, and the call binds it in that slot (`big_make(v1,a0)`).
//
// big_make's PLT stub hands its x8 on untouched, but a function's own
// prototype has no hidden-return parameter the stub could take it as, so its
// tail call refuses the x0 behind it, with a warning: the gap an x8 the call
// cannot carry leaves.
	.text
	.globl	big_make
	.type	big_make,%function
big_make:
	str	x0, [x8]
	add	x1, x0, #1
	str	x1, [x8, #8]
	add	x1, x0, #2
	str	x1, [x8, #16]
	ret
	.size	big_make, .-big_make

	.globl	use_big
	.type	use_big,%function
use_big:
	stp	x29, x30, [sp, #-48]!
	mov	x29, sp
	add	x8, sp, #16
	bl	big_make
	ldr	x0, [sp, #16]
	ldr	x1, [sp, #32]
	add	x0, x0, x1
	ldp	x29, x30, [sp], #48
	ret
	.size	use_big, .-use_big
