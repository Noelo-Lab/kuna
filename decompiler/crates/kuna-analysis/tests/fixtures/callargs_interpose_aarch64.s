// callargs_interpose_aarch64: the AAPCS64 twin of callargs_interpose_x86_64.
// sum_pub and sum_prot are `add x0, x0, x1; ret`, which never reads x2.
// via_plt reaches the default-visibility sum_pub through its PLT stub, via_got
// and call_got through its GOT slot (`adrp; ldr; br`/`blr`), and those keep the
// 5 in x2; direct calls the protected sum_prot, and the 5 is dropped, as it is
// at via_alias, which branches straight to sum_pub through its local alias.
	.text
	.globl	sum_pub
	.type	sum_pub,%function
sum_pub:
	add	x0, x0, x1
	ret
	.size	sum_pub, .-sum_pub

	.set	sum_pub.localalias, sum_pub

	.globl	sum_prot
	.protected	sum_prot
	.type	sum_prot,%function
sum_prot:
	add	x0, x0, x1
	ret
	.size	sum_prot, .-sum_prot

	.globl	via_plt
	.protected	via_plt
	.type	via_plt,%function
via_plt:
	mov	x2, #5
	b	sum_pub
	.size	via_plt, .-via_plt

	.globl	via_got
	.protected	via_got
	.type	via_got,%function
via_got:
	mov	x2, #5
	adrp	x16, :got:sum_pub
	ldr	x16, [x16, :got_lo12:sum_pub]
	br	x16
	.size	via_got, .-via_got

	.globl	call_got
	.protected	call_got
	.type	call_got,%function
call_got:
	stp	x29, x30, [sp, #-16]!
	mov	x2, #5
	adrp	x16, :got:sum_pub
	ldr	x16, [x16, :got_lo12:sum_pub]
	blr	x16
	ldp	x29, x30, [sp], #16
	ret
	.size	call_got, .-call_got

	.globl	direct
	.protected	direct
	.type	direct,%function
direct:
	mov	x2, #5
	b	sum_prot
	.size	direct, .-direct

	.globl	via_alias
	.protected	via_alias
	.type	via_alias,%function
via_alias:
	mov	x2, #5
	b	sum_pub.localalias
	.size	via_alias, .-via_alias
