# Jump-table dispatches from issue #1824's `bound_in_register` and
# `loop_ifelse_switch` as gcc 11, clang 14, clang 21 and clang-cl build them:
# a switch in a loop, checked once on the way in or with its table base set
# ahead of the loop; then four that must still read nothing, and the shapes
# appended after the tables. Every case body calls a function nothing else
# reaches, so a table the walk misses is a missing call edge, and each jump
# table is followed by another, so a read past its end reaches real code.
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

# Appended after the tables, so the addresses above hold. Must read nothing:
# the check admits six values, but the switch's default is unreachable, so
# the compiler sized its table by the four case labels. The next function's
# table follows, so a read of six entries reaches that function's code.
	.globl	chain_short
	.type	chain_short, @function
chain_short:
	cmp	$5, %edi
	ja	.Ls_out
	test	%edx, %edx
	jle	.Ls_out
	lea	.Ls_jt(%rip), %rdx
	mov	%edi, %edi
	movslq	(%rdx,%rdi,4), %rax
	add	%rdx, %rax
	jmp	*%rax
.Ls_c0:
	jmp	t_s_0
.Ls_c1:
	jmp	t_s_1
.Ls_c2:
	jmp	t_s_2
.Ls_c3:
	jmp	t_s_3
.Ls_out:
	mov	$-1, %eax
	ret
	.size	chain_short, .-chain_short

# The function whose table follows chain_short's, read by its own check.
	.globl	chain_next
	.type	chain_next, @function
chain_next:
	cmp	$1, %edi
	ja	.Ln_out
	lea	.Ln_jt(%rip), %rdx
	mov	%edi, %edi
	movslq	(%rdx,%rdi,4), %rax
	add	%rdx, %rax
	jmp	*%rax
.Ln_c0:
	jmp	t_n_0
.Ln_c1:
	jmp	t_n_1
.Ln_out:
	ret
	.size	chain_next, .-chain_next

# Must read nothing: the same short table, followed by the table of a second
# switch in the same function, whose entries measured from the first table
# land in the function's own code.
	.globl	chain_pair
	.type	chain_pair, @function
chain_pair:
	cmp	$5, %edi
	ja	.Lp_second
	test	%edx, %edx
	jle	.Lp_second
	lea	.Lp_jt(%rip), %rdx
	mov	%edi, %edi
	movslq	(%rdx,%rdi,4), %rax
	add	%rdx, %rax
	jmp	*%rax
.Lp_c0:
	jmp	t_p_0
.Lp_c1:
	jmp	t_p_1
.Lp_c2:
	jmp	t_p_2
.Lp_c3:
	jmp	t_p_3
.Lp_second:
	cmp	$3, %esi
	ja	.Lp_out
	lea	.Lp_jt2(%rip), %rdx
	mov	%esi, %esi
	movslq	(%rdx,%rsi,4), %rax
	add	%rdx, %rax
	jmp	*%rax
.Lp_d0:
	jmp	t_p_4
.Lp_d1:
	jmp	t_p_5
.Lp_d2:
	jmp	t_p_6
.Lp_d3:
	jmp	t_p_7
.Lp_out:
	ret
	.size	chain_pair, .-chain_pair

	.irp	f, t_s_0, t_s_1, t_s_2, t_s_3, t_n_0, t_n_1, t_p_0, t_p_1, t_p_2, t_p_3, t_p_4, t_p_5, t_p_6, t_p_7
	.globl	\f
	.type	\f, @function
\f:
	nop
	ret
	.endr

	.p2align 2
.Ls_jt:
	.long	.Ls_c0-.Ls_jt, .Ls_c1-.Ls_jt, .Ls_c2-.Ls_jt, .Ls_c3-.Ls_jt
.Ln_jt:
	.long	.Ln_c0-.Ln_jt, .Ln_c1-.Ln_jt
.Lp_jt:
	.long	.Lp_c0-.Lp_jt, .Lp_c1-.Lp_jt, .Lp_c2-.Lp_jt, .Lp_c3-.Lp_jt
.Lp_jt2:
	.long	.Lp_d0-.Lp_jt2, .Lp_d1-.Lp_jt2, .Lp_d2-.Lp_jt2, .Lp_d3-.Lp_jt2
	.long	.Lk_c0-.Lk_jt, .Lk_c1-.Lk_jt

# Appended after chain_pair's tables, so the addresses above hold. Must read
# nothing (clang 14 -O2 -fPIE): the check admits six values above the first
# switch's four-entry table, and the table that follows is a second switch's,
# whose base is set ahead of a loop and kept across the loop's call, so only
# the code that names its address says where it starts.
	.globl	chain_named
	.type	chain_named, @function
chain_named:
	push	%rbx
	push	%r15
	cmp	$5, %edi
	ja	.Lu_second
	test	%edx, %edx
	jle	.Lu_second
	lea	.Lu_jt(%rip), %rcx
	mov	%edi, %eax
	movslq	(%rcx,%rax,4), %rax
	add	%rcx, %rax
	jmp	*%rax
.Lu_c0:
	call	t_u_0
	jmp	.Lu_out
.Lu_c1:
	call	t_u_1
	jmp	.Lu_out
.Lu_c2:
	call	t_u_2
	jmp	.Lu_out
.Lu_c3:
	call	t_u_3
	jmp	.Lu_out
.Lu_second:
	cmp	$3, %esi
	ja	.Lu_out
	mov	%edx, %ebx
	lea	.Lu_jt2(%rip), %r15
.Lu_head:
	call	t_u_tick
	mov	%esi, %eax
	movslq	(%r15,%rax,4), %rax
	add	%r15, %rax
	jmp	*%rax
.Lu_d0:
	call	t_u_4
	jmp	.Lu_latch
.Lu_d1:
	call	t_u_5
	jmp	.Lu_latch
.Lu_d2:
	call	t_u_6
	jmp	.Lu_latch
.Lu_d3:
	call	t_u_7
.Lu_latch:
	dec	%ebx
	jg	.Lu_head
.Lu_out:
	pop	%r15
	pop	%rbx
	ret
	.size	chain_named, .-chain_named

# Must read four (clang 14 -O2, `if (op > 3) return err(...); switch (op)`
# with an unreachable default): `cmp $4,%dl; jb` enters the dispatch, the
# error path falls through ahead of it, and the next function's table
# follows. chain_jb_next is the same, followed by a word naming code.
	.globl	chain_jb
	.type	chain_jb, @function
chain_jb:
	push	%rbx
	mov	%esi, %ebx
	cmpb	$4, %dl
	jb	.Lj_go
	mov	%ebx, %edi
	call	t_j_err
	mov	%eax, %edi
	pop	%rbx
	jmp	t_j_err
.Lj_go:
	movzbl	%dl, %eax
	lea	.Lj_jt(%rip), %rcx
	movslq	(%rcx,%rax,4), %rax
	add	%rcx, %rax
	jmp	*%rax
.Lj_c0:
	call	t_j_0
	jmp	.Lj_out
.Lj_c1:
	call	t_j_1
	jmp	.Lj_out
.Lj_c2:
	call	t_j_2
	jmp	.Lj_out
.Lj_c3:
	call	t_j_3
.Lj_out:
	pop	%rbx
	ret
	.size	chain_jb, .-chain_jb

	.globl	chain_jb_next
	.type	chain_jb_next, @function
chain_jb_next:
	push	%rbx
	mov	%esi, %ebx
	cmpb	$4, %dl
	jb	.Li_go
	mov	%ebx, %edi
	call	t_j_err
	mov	%eax, %edi
	pop	%rbx
	jmp	t_j_err
.Li_go:
	movzbl	%dl, %eax
	lea	.Li_jt(%rip), %rcx
	movslq	(%rcx,%rax,4), %rax
	add	%rcx, %rax
	jmp	*%rax
.Li_c0:
	call	t_i_0
	jmp	.Li_out
.Li_c1:
	call	t_i_1
	jmp	.Li_out
.Li_c2:
	call	t_i_2
	jmp	.Li_out
.Li_c3:
	call	t_i_3
.Li_out:
	pop	%rbx
	ret
	.size	chain_jb_next, .-chain_jb_next

# clang 14 -O2 -fPIE: a loop switch whose base is set ahead of the loop. The
# head reads the table through the check on the way in; every case body but
# the last jumps to the latch, which dispatches again, and the last falls into
# it from an `and $1`, which bounds only its own path: the latch's dispatch
# must not read two cases.
	.globl	loop_mask
	.type	loop_mask, @function
loop_mask:
	push	%rbp
	push	%r15
	push	%r14
	push	%r12
	push	%rbx
	cmp	$3, %edi
	ja	.Lv_out
	test	%ecx, %ecx
	jle	.Lv_out
	mov	%rdx, %r14
	mov	%ecx, %r12d
	xor	%ebx, %ebx
	mov	%edi, %eax
	lea	.Lv_jt(%rip), %rbp
	movslq	(%rbp,%rax,4), %rax
	add	%rbp, %rax
	xor	%r15d, %r15d
	jmp	*%rax
.Lv_c0:
	call	t_v_0
	xor	%eax, %eax
	testb	$1, (%r14,%r15)
	sete	%al
	add	$2, %eax
	jmp	.Lv_latch
.Lv_c1:
	call	t_v_1
	movzbl	(%r14,%r15), %eax
	and	$2, %eax
	jmp	.Lv_latch
.Lv_c2:
	call	t_v_2
	xor	%eax, %eax
	testb	$4, (%r14,%r15)
	sete	%al
	lea	1(,%rax,2), %eax
	jmp	.Lv_latch
.Lv_c3:
	call	t_v_3
	movzbl	(%r14,%r15), %eax
	shr	$2, %eax
	and	$1, %eax
.Lv_latch:
	add	$1, %r15
	cmp	%r15, %r12
	je	.Lv_out
	mov	%eax, %eax
	movslq	(%rbp,%rax,4), %rax
	add	%rbp, %rax
	jmp	*%rax
.Lv_out:
	mov	%ebx, %eax
	pop	%rbx
	pop	%r12
	pop	%r14
	pop	%r15
	pop	%rbp
	ret
	.size	loop_mask, .-loop_mask

	.irp	f, t_u_0, t_u_1, t_u_2, t_u_3, t_u_4, t_u_5, t_u_6, t_u_7, t_u_tick, t_j_err, t_j_0, t_j_1, t_j_2, t_j_3, t_i_0, t_i_1, t_i_2, t_i_3, t_v_0, t_v_1, t_v_2, t_v_3
	.globl	\f
	.type	\f, @function
\f:
	nop
	ret
	.endr

	.p2align 2
.Lu_jt:
	.long	.Lu_c0-.Lu_jt, .Lu_c1-.Lu_jt, .Lu_c2-.Lu_jt, .Lu_c3-.Lu_jt
.Lu_jt2:
	.long	.Lu_d0-.Lu_jt2, .Lu_d1-.Lu_jt2, .Lu_d2-.Lu_jt2, .Lu_d3-.Lu_jt2
.Lj_jt:
	.long	.Lj_c0-.Lj_jt, .Lj_c1-.Lj_jt, .Lj_c2-.Lj_jt, .Lj_c3-.Lj_jt
.Li_jt:
	.long	.Li_c0-.Li_jt, .Li_c1-.Li_jt, .Li_c2-.Li_jt, .Li_c3-.Li_jt
	.long	.Lv_c0-.Li_jt
.Lv_jt:
	.long	.Lv_c0-.Lv_jt, .Lv_c1-.Lv_jt, .Lv_c2-.Lv_jt, .Lv_c3-.Lv_jt
	.long	.Lk_c0-.Lk_jt, .Lk_c1-.Lk_jt
