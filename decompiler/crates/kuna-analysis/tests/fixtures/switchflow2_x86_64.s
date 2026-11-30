# Jump-table dispatches whose base lies above a block boundary the reference
# walk crosses only since issue #1824's follow-up: a byte-index (two-level)
# table, and a dispatch block several branches of one straight run enter;
# then five that must still read nothing. Every case body calls a function
# nothing else reaches, so a table the walk misses is a missing call edge.
#
# Build (binutils 2.38):
#   as -o switchflow2_x86_64.o switchflow2_x86_64.s
#   ld -Ttext=0x100000 --build-id=none -e map_after -o switchflow2_x86_64 switchflow2_x86_64.o
	.text
# The base MSVC measures its tables from (`__ImageBase`), which is no table:
# int3 padding ahead of the first function.
.Limg_base:
	.fill	16, 1, 0xcc

# MSVC /O2: one base shared by two switches; the second maps ten selector
# values onto four bodies through a byte table ahead of its jump table, and is
# dispatched after the first one's case bodies end in jmp. Its jump table is
# followed by `chain`'s, measured from the same base, so a read of ten entries
# runs on into real code.
	.globl	map_after
	.type	map_after, @function
map_after:
	push	%rbx
	push	%rdi
	mov	%edi, %ecx
	mov	%esi, %ebx
	lea	.Limg_base(%rip), %rdi
	cmp	$3, %ecx
	ja	.Lm_def
	mov	%ecx, %eax
	mov	(.Lm_jt1-.Limg_base)(%rdi,%rax,4), %ecx
	add	%rdi, %rcx
	jmp	*%rcx
.Lm_a0:
	call	t_m1_0
	jmp	.Lm_sw2
.Lm_a1:
	call	t_m1_1
	jmp	.Lm_sw2
.Lm_a2:
	call	t_m1_2
	jmp	.Lm_sw2
.Lm_a3:
	call	t_m1_3
	jmp	.Lm_sw2
.Lm_def:
	mov	$-1, %r8d
.Lm_sw2:
	cmp	$9, %ebx
	ja	.Lm_out
	movzbl	(.Lm_map-.Limg_base)(%rdi,%rbx,1), %eax
	mov	(.Lm_jt2-.Limg_base)(%rdi,%rax,4), %ecx
	add	%rdi, %rcx
	jmp	*%rcx
.Lm_b0:
	call	t_m2_0
	jmp	.Lm_out
.Lm_b1:
	call	t_m2_1
	jmp	.Lm_out
.Lm_b2:
	call	t_m2_2
	jmp	.Lm_out
.Lm_b3:
	call	t_m2_3
.Lm_out:
	pop	%rdi
	pop	%rbx
	ret
	.size	map_after, .-map_after

# MSVC /O2: `if (a && b && c) { ...; continue; }` above a switch. Each failed
# test jumps to the dispatch and the guarded arm ends in jmp, so three
# branches enter the dispatch block and nothing falls into it; the base is
# hoisted above the loop.
	.globl	chain
	.type	chain, @function
chain:
	push	%rbx
	push	%r15
	lea	.Limg_base(%rip), %r15
	xor	%ebx, %ebx
.Lc_loop:
	cmpb	$0, 1(%rdi,%rbx,4)
	je	.Lc_disp
	test	%esi, %esi
	jle	.Lc_disp
	cmpb	$0, 2(%rdi,%rbx,4)
	je	.Lc_disp
	call	branch_a
	jmp	.Lc_next
.Lc_disp:
	movzbl	(%rdi,%rbx,4), %eax
	cmp	$3, %eax
	ja	.Lc_def
	mov	(.Lc_jt-.Limg_base)(%r15,%rax,4), %eax
	add	%r15, %rax
	jmp	*%rax
.Lc_c0:
	call	t_c_0
	jmp	.Lc_next
.Lc_c1:
	call	t_c_1
	jmp	.Lc_next
.Lc_c2:
	call	t_c_2
	jmp	.Lc_next
.Lc_c3:
	call	t_c_3
	jmp	.Lc_next
.Lc_def:
	xor	$5, %esi
.Lc_next:
	inc	%ebx
	cmp	$16, %ebx
	jl	.Lc_loop
	pop	%r15
	pop	%rbx
	ret
	.size	chain, .-chain

# Not read: the byte table skips the value 2, which no compiler emits.
	.globl	map_sparse
	.type	map_sparse, @function
map_sparse:
	push	%rdi
	lea	.Limg_base(%rip), %rdi
	test	%ecx, %ecx
	je	.Lp_sw
	xor	%eax, %eax
	pop	%rdi
	ret
.Lp_sw:
	cmp	$9, %esi
	ja	.Lp_out
	mov	%esi, %esi
	movzbl	(.Lp_map-.Limg_base)(%rdi,%rsi,1), %eax
	mov	(.Lp_jt-.Limg_base)(%rdi,%rax,4), %ecx
	add	%rdi, %rcx
	jmp	*%rcx
.Lp_c0:
	jmp	t_p_0
.Lp_c1:
	jmp	t_p_1
.Lp_c2:
	jmp	t_p_2
.Lp_c3:
	jmp	t_p_3
.Lp_out:
	pop	%rdi
	ret
	.size	map_sparse, .-map_sparse

# Not read: the check nearest the jump bounds another register than the one
# the byte table is indexed by.
	.globl	map_other
	.type	map_other, @function
map_other:
	push	%rdi
	lea	.Limg_base(%rip), %rdi
	test	%ecx, %ecx
	je	.Lq_sw
	xor	%eax, %eax
	pop	%rdi
	ret
.Lq_sw:
	cmp	$9, %edx
	ja	.Lq_out
	mov	%esi, %esi
	movzbl	(.Lq_map-.Limg_base)(%rdi,%rsi,1), %eax
	mov	(.Lq_jt-.Limg_base)(%rdi,%rax,4), %ecx
	add	%rdi, %rcx
	jmp	*%rcx
.Lq_c0:
	jmp	t_q_0
.Lq_c1:
	jmp	t_q_1
.Lq_c2:
	jmp	t_q_2
.Lq_c3:
	jmp	t_q_3
.Lq_out:
	pop	%rdi
	ret
	.size	map_other, .-map_other

# Not read: the run holding the branches into the dispatch block loads
# another base between them, so the base depends on which branch entered.
	.globl	chain_write
	.type	chain_write, @function
chain_write:
	push	%r15
	lea	.Limg_base(%rip), %r15
	cmpb	$0, 1(%rdi)
	je	.Lw_disp
	lea	sink(%rip), %r15
	test	%esi, %esi
	jle	.Lw_disp
	call	branch_a
	jmp	.Lw_out
.Lw_disp:
	movzbl	(%rdi), %eax
	cmp	$3, %eax
	ja	.Lw_out
	mov	(.Lw_jt-.Limg_base)(%r15,%rax,4), %eax
	add	%r15, %rax
	jmp	*%rax
.Lw_c0:
	jmp	t_w_0
.Lw_c1:
	jmp	t_w_1
.Lw_c2:
	jmp	t_w_2
.Lw_c3:
	jmp	t_w_3
.Lw_out:
	pop	%r15
	ret
	.size	chain_write, .-chain_write

# Not read: a branch from a path that loads another base enters the run
# between the branches into the dispatch block.
	.globl	chain_entered
	.type	chain_entered, @function
chain_entered:
	push	%r15
	lea	.Limg_base(%rip), %r15
	test	%edx, %edx
	jne	.Le_side
	cmpb	$0, 1(%rdi)
	je	.Le_disp
.Le_mid:
	test	%esi, %esi
	jle	.Le_disp
	call	branch_a
	jmp	.Le_out
.Le_side:
	lea	sink(%rip), %r15
	jmp	.Le_mid
.Le_disp:
	movzbl	(%rdi), %eax
	cmp	$3, %eax
	ja	.Le_out
	mov	(.Le_jt-.Limg_base)(%r15,%rax,4), %eax
	add	%r15, %rax
	jmp	*%rax
.Le_c0:
	jmp	t_e_0
.Le_c1:
	jmp	t_e_1
.Le_c2:
	jmp	t_e_2
.Le_c3:
	jmp	t_e_3
.Le_out:
	pop	%r15
	ret
	.size	chain_entered, .-chain_entered

# Not read: the branches into the dispatch block sit in two runs, the second
# of which loads another base.
	.globl	chain_split
	.type	chain_split, @function
chain_split:
	push	%r15
	lea	.Limg_base(%rip), %r15
	cmpb	$0, 1(%rdi)
	je	.Ls_disp
	call	branch_a
	jmp	.Ls_two
.Ls_back:
	call	branch_b
	jmp	.Ls_out
.Ls_two:
	lea	sink(%rip), %r15
	test	%esi, %esi
	jle	.Ls_disp
	jmp	.Ls_back
.Ls_disp:
	movzbl	(%rdi), %eax
	cmp	$3, %eax
	ja	.Ls_out
	mov	(.Ls_jt-.Limg_base)(%r15,%rax,4), %eax
	add	%r15, %rax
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
	pop	%r15
	ret
	.size	chain_split, .-chain_split

	.globl	branch_a
	.type	branch_a, @function
branch_a:
	ret
	.globl	branch_b
	.type	branch_b, @function
branch_b:
	ret

	.irp	f, t_m1_0, t_m1_1, t_m1_2, t_m1_3, t_m2_0, t_m2_1, t_m2_2, t_m2_3, t_c_0, t_c_1, t_c_2, t_c_3, t_p_0, t_p_1, t_p_2, t_p_3, t_q_0, t_q_1, t_q_2, t_q_3, t_w_0, t_w_1, t_w_2, t_w_3, t_e_0, t_e_1, t_e_2, t_e_3, t_s_0, t_s_1, t_s_2, t_s_3
	.globl	\f
	.type	\f, @function
\f:
	nop
	ret
	.endr

# The tables, in the code section as MSVC places them.
	.p2align 2
.Lm_jt1:
	.long	.Lm_a0-.Limg_base, .Lm_a1-.Limg_base, .Lm_a2-.Limg_base, .Lm_a3-.Limg_base
.Lm_jt2:
	.long	.Lm_b0-.Limg_base, .Lm_b1-.Limg_base, .Lm_b2-.Limg_base, .Lm_b3-.Limg_base
.Lc_jt:
	.long	.Lc_c0-.Limg_base, .Lc_c1-.Limg_base, .Lc_c2-.Limg_base, .Lc_c3-.Limg_base
.Lp_jt:
	.long	.Lp_c0-.Limg_base, .Lp_c1-.Limg_base, .Lp_c2-.Limg_base, .Lp_c3-.Limg_base
.Lq_jt:
	.long	.Lq_c0-.Limg_base, .Lq_c1-.Limg_base, .Lq_c2-.Limg_base, .Lq_c3-.Limg_base
.Lw_jt:
	.long	.Lw_c0-.Limg_base, .Lw_c1-.Limg_base, .Lw_c2-.Limg_base, .Lw_c3-.Limg_base
.Le_jt:
	.long	.Le_c0-.Limg_base, .Le_c1-.Limg_base, .Le_c2-.Limg_base, .Le_c3-.Limg_base
.Ls_jt:
	.long	.Ls_c0-.Limg_base, .Ls_c1-.Limg_base, .Ls_c2-.Limg_base, .Ls_c3-.Limg_base
.Lm_map:
	.byte	0, 1, 2, 3, 0, 1, 2, 3, 3, 2
.Lp_map:
	.byte	0, 1, 3, 3, 0, 1, 3, 3, 3, 0
.Lq_map:
	.byte	0, 1, 2, 3, 0, 1, 2, 3, 3, 2

	.bss
	.p2align 2
sink:
	.zero	4
