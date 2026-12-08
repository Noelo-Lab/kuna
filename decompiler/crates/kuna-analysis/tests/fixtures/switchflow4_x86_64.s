# Jump-table dispatches from issue #1824's `bound_in_register` and
# `loop_ifelse_switch` as gcc 11, clang 14, clang 21 and clang-cl build them:
# a switch in a loop, checked once on the way in or with its table base set
# ahead of the loop; then four that must still read nothing. Every case body
# calls a function nothing else reaches, so a table the walk misses is a
# missing call edge, and each jump table is followed by another, so a read
# past its end reaches real code.
#
# Build (binutils 2.38):
#   as -o switchflow4_x86_64.o switchflow4_x86_64.s
#   ld -Ttext=0x100000 --build-id=none -e chain_skip -o switchflow4_x86_64 switchflow4_x86_64.o
	.text

# gcc 11 -O2: `if (k > 3) return -1; if (n <= 0) return 0;` and then the
# dispatch, whose nearest check tests n.
	.globl	chain_skip
	.type	chain_skip, @function
chain_skip:
	mov	%rsi, %r8
	mov	%edx, %esi
	cmp	$3, %edi
	ja	.Lk_out
	test	%edx, %edx
	jle	.Lk_zero
	lea	.Lk_jt(%rip), %rdx
	mov	%edi, %edi
	movslq	(%rdx,%rdi,4), %rax
	add	%rdx, %rax
	jmp	*%rax
.Lk_c0:
	jmp	t_k_0
.Lk_c1:
	jmp	t_k_1
.Lk_c2:
	jmp	t_k_2
.Lk_c3:
	jmp	t_k_3
.Lk_zero:
	xor	%eax, %eax
	ret
.Lk_out:
	mov	$-1, %eax
	ret
	.size	chain_skip, .-chain_skip

# clang 21 -O2 and clang-cl /O2: the same checks, the base set ahead of the
# loop, and a jmp into the loop head. Only the case bodies reach the latch.
	.globl	chain_jmp
	.type	chain_jmp, @function
chain_jmp:
	mov	$-1, %eax
	cmp	$3, %edi
	ja	.Lc_ret
	test	%edx, %edx
	jle	.Lc_zero
	push	%rbx
	push	%r12
	mov	%edx, %ebx
	lea	.Lc_jt(%rip), %r12
	xor	%eax, %eax
	jmp	.Lc_head
.Lc_latch:
	dec	%ebx
	je	.Lc_done
.Lc_head:
	mov	%edi, %ecx
	movslq	(%r12,%rcx,4), %rcx
	add	%r12, %rcx
	jmp	*%rcx
.Lc_c0:
	call	t_c_0
	mov	$2, %edi
	jmp	.Lc_latch
.Lc_c1:
	call	t_c_1
	xor	%edi, %edi
	jmp	.Lc_latch
.Lc_c2:
	call	t_c_2
	mov	$3, %edi
	jmp	.Lc_latch
.Lc_c3:
	call	t_c_3
	mov	$1, %edi
	jmp	.Lc_latch
.Lc_done:
	pop	%r12
	pop	%rbx
	ret
.Lc_zero:
	xor	%eax, %eax
.Lc_ret:
	ret
	.size	chain_jmp, .-chain_jmp

# clang 14 -O2: the check is at the loop head, and the base is set ahead of
# the loop, which a jmp enters and the latch falls into.
	.globl	loop_base
	.type	loop_base, @function
loop_base:
	push	%rbx
	push	%r12
	mov	%edx, %ebx
	lea	.Lb_jt(%rip), %r12
	jmp	.Lb_head
.Lb_next:
	dec	%ebx
	je	.Lb_done
.Lb_head:
	cmp	$3, %edi
	ja	.Lb_next
	mov	%edi, %eax
	movslq	(%r12,%rax,4), %rax
	add	%r12, %rax
	jmp	*%rax
.Lb_c0:
	call	t_b_0
	mov	$1, %edi
	jmp	.Lb_next
.Lb_c1:
	call	t_b_1
	mov	$2, %edi
	jmp	.Lb_next
.Lb_c2:
	call	t_b_2
	mov	$3, %edi
	jmp	.Lb_next
.Lb_c3:
	call	t_b_3
	xor	%edi, %edi
	jmp	.Lb_next
.Lb_done:
	pop	%r12
	pop	%rbx
	ret
	.size	loop_base, .-loop_base

# clang-cl /O2 `loop_ifelse_switch`: each word picks a call, then is
# switched on. The base and the word stay in callee-saved registers across
# the calls, and the two arms check the word and enter the dispatch.
	.globl	loop_calls
	.type	loop_calls, @function
loop_calls:
	push	%rbx
	push	%r12
	push	%r13
	push	%r14
	mov	%rdi, %rbx
	xor	%r13d, %r13d
	lea	.Lq_jt(%rip), %r12
	jmp	.Lq_top
.Lq_next:
	inc	%r13
	cmp	$64, %r13
	je	.Lq_done
.Lq_top:
	mov	(%rbx,%r13,4), %r14d
	test	$1, %r14b
	jne	.Lq_odd
	call	t_q_even
	cmp	$3, %r14d
	ja	.Lq_default
.Lq_dispatch:
	mov	%r14d, %eax
	movslq	(%r12,%rax,4), %rax
	add	%r12, %rax
	jmp	*%rax
.Lq_odd:
	call	t_q_odd
	cmp	$3, %r14d
	jbe	.Lq_dispatch
.Lq_default:
	xor	$1, %eax
	jmp	.Lq_next
.Lq_c0:
	call	t_q_0
	jmp	.Lq_next
.Lq_c1:
	call	t_q_1
	jmp	.Lq_next
.Lq_c2:
	call	t_q_2
	jmp	.Lq_next
.Lq_c3:
	call	t_q_3
	jmp	.Lq_next
.Lq_done:
	pop	%r14
	pop	%r13
	pop	%r12
	pop	%rbx
	ret
	.size	loop_calls, .-loop_calls

# Must read nothing: the second check tests k - 2, so only k = 0 and 1 reach
# the two-entry table, though the first check admits four.
	.globl	chain_derived
	.type	chain_derived, @function
chain_derived:
	lea	-2(%rdi), %edx
	cmp	$3, %edi
	ja	.Ld_out
	test	%edx, %edx
	jns	.Ld_out
	lea	.Ld_jt(%rip), %rdx
	mov	%edi, %edi
	movslq	(%rdx,%rdi,4), %rax
	add	%rdx, %rax
	jmp	*%rax
.Ld_c0:
	jmp	t_d_0
.Ld_c1:
	jmp	t_d_1
.Ld_out:
	mov	$-1, %eax
	ret
	.size	chain_derived, .-chain_derived

# Must read nothing: the second check reads memory, which may hold anything
# about k.
	.globl	chain_memory
	.type	chain_memory, @function
chain_memory:
	cmp	$3, %edi
	ja	.Lm_out
	cmpl	$0, (%rsi)
	je	.Lm_out
	lea	.Lm_jt(%rip), %rdx
	mov	%edi, %edi
	movslq	(%rdx,%rdi,4), %rax
	add	%rdx, %rax
	jmp	*%rax
.Lm_c0:
	jmp	t_m_0
.Lm_c1:
	jmp	t_m_1
.Lm_c2:
	jmp	t_m_2
.Lm_c3:
	jmp	t_m_3
.Lm_out:
	mov	$-1, %eax
	ret
	.size	chain_memory, .-chain_memory

# Must read nothing: the latch, which the check's ja reaches, sets the base
# register to another table before it branches back to the loop head.
	.globl	loop_write
	.type	loop_write, @function
loop_write:
	push	%rbx
	push	%r12
	mov	%edx, %ebx
	lea	.Lw_jt(%rip), %r12
	jmp	.Lw_head
.Lw_next:
	lea	.Lx_jt(%rip), %r12
	dec	%ebx
	jne	.Lw_head
	pop	%r12
	pop	%rbx
	ret
.Lw_head:
	cmp	$3, %edi
	ja	.Lw_next
	mov	%edi, %eax
	movslq	(%r12,%rax,4), %rax
	add	%r12, %rax
	jmp	*%rax
.Lw_c0:
	call	t_w_0
	jmp	.Lw_next
.Lw_c1:
	call	t_w_1
	jmp	.Lw_next
.Lw_c2:
	call	t_w_2
	jmp	.Lw_next
.Lw_c3:
	call	t_w_3
	jmp	.Lw_next
	.size	loop_write, .-loop_write

# Must read nothing: the base is in r10, which the call on the latch does not
# preserve.
	.globl	loop_clobber
	.type	loop_clobber, @function
loop_clobber:
	push	%rbx
	mov	%edx, %ebx
	lea	.Ly_jt(%rip), %r10
	jmp	.Ly_head
.Ly_next:
	call	t_y_tick
	dec	%ebx
	je	.Ly_done
.Ly_head:
	cmp	$3, %edi
	ja	.Ly_next
	mov	%edi, %eax
	movslq	(%r10,%rax,4), %rax
	add	%r10, %rax
	jmp	*%rax
.Ly_c0:
	call	t_y_0
	jmp	.Ly_next
.Ly_c1:
	call	t_y_1
	jmp	.Ly_next
.Ly_c2:
	call	t_y_2
	jmp	.Ly_next
.Ly_c3:
	call	t_y_3
	jmp	.Ly_next
.Ly_done:
	pop	%rbx
	ret
	.size	loop_clobber, .-loop_clobber

	.irp	f, t_k_0, t_k_1, t_k_2, t_k_3, t_c_0, t_c_1, t_c_2, t_c_3, t_b_0, t_b_1, t_b_2, t_b_3, t_q_0, t_q_1, t_q_2, t_q_3, t_q_even, t_q_odd, t_d_0, t_d_1, t_m_0, t_m_1, t_m_2, t_m_3, t_w_0, t_w_1, t_w_2, t_w_3, t_y_0, t_y_1, t_y_2, t_y_3, t_y_tick
	.globl	\f
	.type	\f, @function
\f:
	nop
	ret
	.endr

# The tables, each followed by the next.
	.p2align 2
.Lk_jt:
	.long	.Lk_c0-.Lk_jt, .Lk_c1-.Lk_jt, .Lk_c2-.Lk_jt, .Lk_c3-.Lk_jt
.Lc_jt:
	.long	.Lc_c0-.Lc_jt, .Lc_c1-.Lc_jt, .Lc_c2-.Lc_jt, .Lc_c3-.Lc_jt
.Lb_jt:
	.long	.Lb_c0-.Lb_jt, .Lb_c1-.Lb_jt, .Lb_c2-.Lb_jt, .Lb_c3-.Lb_jt
.Lq_jt:
	.long	.Lq_c0-.Lq_jt, .Lq_c1-.Lq_jt, .Lq_c2-.Lq_jt, .Lq_c3-.Lq_jt
.Ld_jt:
	.long	.Ld_c0-.Ld_jt, .Ld_c1-.Ld_jt
.Lm_jt:
	.long	.Lm_c0-.Lm_jt, .Lm_c1-.Lm_jt, .Lm_c2-.Lm_jt, .Lm_c3-.Lm_jt
.Lw_jt:
	.long	.Lw_c0-.Lw_jt, .Lw_c1-.Lw_jt, .Lw_c2-.Lw_jt, .Lw_c3-.Lw_jt
.Lx_jt:
	.long	.Lw_c3-.Lx_jt, .Lw_c2-.Lx_jt, .Lw_c1-.Lx_jt, .Lw_c0-.Lx_jt
.Ly_jt:
	.long	.Ly_c0-.Ly_jt, .Ly_c1-.Ly_jt, .Ly_c2-.Ly_jt, .Ly_c3-.Ly_jt
	.long	.Lk_c0-.Lk_jt, .Lk_c1-.Lk_jt, .Lk_c2-.Lk_jt, .Lk_c3-.Lk_jt
