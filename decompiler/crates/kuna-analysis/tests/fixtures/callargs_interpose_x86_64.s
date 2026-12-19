// callargs_interpose_x86_64: a trailing argument the callee's body never
// reads, at calls the dynamic linker resolves and at one it does not.
//
// sum_pub and sum_prot are the same body, `lea (%rdi,%rsi),%rax; ret`, which
// never reads rdx. sum_pub is a default-visibility export of a shared library,
// so a call that reaches it through the dynamic linker -- its PLT stub
// (via_plt), or its GOT slot as -fno-plt builds do (via_got's `jmp
// *sum_pub@GOTPCREL(%rip)`, call_got's `call *...`) -- may run another
// object's sum_pub, whose body may read rdx: those calls keep the 5. direct
// calls sum_prot, a protected symbol the linker binds here, so the body read is
// the one that runs, and the 5 is dropped as no argument. via_alias branches
// straight to sum_pub through the local alias gcc's -fno-semantic-interposition
// emits (`sum_pub.localalias`), as -Bsymbolic-functions links libjansson's
// calls: a direct branch always runs the body it names, so it drops the 5 too.
	.text
	.globl	sum_pub
	.type	sum_pub,@function
sum_pub:
	leaq	(%rdi,%rsi), %rax
	ret
	.size	sum_pub, .-sum_pub

	.set	sum_pub.localalias, sum_pub

	.globl	sum_prot
	.protected	sum_prot
	.type	sum_prot,@function
sum_prot:
	leaq	(%rdi,%rsi), %rax
	ret
	.size	sum_prot, .-sum_prot

	.globl	via_plt
	.protected	via_plt
	.type	via_plt,@function
via_plt:
	movl	$5, %edx
	jmp	sum_pub@PLT
	.size	via_plt, .-via_plt

	.globl	via_got
	.protected	via_got
	.type	via_got,@function
via_got:
	movl	$5, %edx
	jmp	*sum_pub@GOTPCREL(%rip)
	.size	via_got, .-via_got

	.globl	call_got
	.protected	call_got
	.type	call_got,@function
call_got:
	subq	$8, %rsp
	movl	$5, %edx
	call	*sum_pub@GOTPCREL(%rip)
	addq	$8, %rsp
	ret
	.size	call_got, .-call_got

	.globl	direct
	.protected	direct
	.type	direct,@function
direct:
	movl	$5, %edx
	jmp	sum_prot
	.size	direct, .-direct

	.globl	via_alias
	.protected	via_alias
	.type	via_alias,@function
via_alias:
	movl	$5, %edx
	jmp	sum_pub.localalias
	.size	via_alias, .-via_alias
