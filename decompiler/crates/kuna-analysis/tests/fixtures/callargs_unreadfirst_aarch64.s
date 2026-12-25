// callargs_unreadfirst_aarch64: a callee that never reads its first parameter.
//
// free_ext(ctx, p) is libtiff's `_TIFFfreeExt(TIFF *tif, void *p)`: `mov x0,
// x1; b release`, which never reads tif. grow's caller passes NULL there, and
// gcc leaves it in the x0 the failed realloc_ext returned. The dead-argument
// veto dropped that x0 as an earlier call's leftover the callee overwrites,
// and the p behind it could then bind only to tif's slot, so the call was
// refused: `free_ext();` with a warning. free_ext's own recovered list names
// x0, so the call keeps it: `free_ext(0,a0)`.
	.text
	.globl	release
	.protected	release
	.type	release,%function
release:
	str	xzr, [x0]
	ret
	.size	release, .-release

	.globl	free_ext
	.protected	free_ext
	.type	free_ext,%function
free_ext:
	mov	x0, x1
	b	release
	.size	free_ext, .-free_ext

	.globl	realloc_ext
	.protected	realloc_ext
	.type	realloc_ext,%function
realloc_ext:
	cmp	x2, #64
	csel	x0, x1, xzr, ls
	ret
	.size	realloc_ext, .-realloc_ext

	.globl	grow
	.protected	grow
	.type	grow,%function
grow:
	stp	x29, x30, [sp, #-32]!
	mov	x29, sp
	str	x19, [sp, #16]
	mov	x19, x0
	mov	x2, x1
	mov	x1, x0
	mov	x0, #0
	bl	realloc_ext
	cbnz	x0, 1f
	mov	x1, x19
	bl	free_ext
	mov	x0, #0
1:	ldr	x19, [sp, #16]
	ldp	x29, x30, [sp], #32
	ret
	.size	grow, .-grow
