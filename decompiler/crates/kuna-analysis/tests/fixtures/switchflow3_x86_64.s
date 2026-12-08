# Jump-table dispatches from issue #1824's second follow-up: a range check
# against a register that holds one constant on every decoded path into it
# (MSVC /O2), which is read; three indexes built from comparisons with no range
# check at all (MSVC /O2, clang 21, and clang's Swift enum tag, whose table has
# an entry no value selects), which are not, since a `default` the compiler is
# told is unreachable sizes the table by the case labels and not by the values
# the index takes; then six more that must read nothing. Every case body
# calls a function nothing else reaches, so a table the walk misses is a
# missing call edge, and each jump table is followed by another, so a read
# past its end reaches real code.
#
# Build (binutils 2.38):
#   as -o switchflow3_x86_64.o switchflow3_x86_64.s
#   ld -Ttext=0x100000 --build-id=none -e held -o switchflow3_x86_64 switchflow3_x86_64.o
	.text
# The base MSVC measures its tables from (`__ImageBase`), which is no table:
# int3 padding ahead of the first function.
.Limg_base:
	.fill	16, 1, 0xcc

# MSVC /O2: the last case is kept in r12d because case 0 sets the selector
# from it, so the range check is `cmp ecx, r12d; ja`. The check is the loop
# head, which the latch's jnz enters.
	.globl	held
	.type	held, @function
held:
	push	%rbx
	push	%rbp
	push	%r12
	mov	%edi, %ecx
	mov	%esi, %ebx
	lea	.Limg_base(%rip), %rbp
	mov	$3, %r12d
.Lh_loop:
	cmp	%r12d, %ecx
	ja	.Lh_next
	mov	%ecx, %eax
	mov	(.Lh_jt-.Limg_base)(%rbp,%rax,4), %edx
	add	%rbp, %rdx
	jmp	*%rdx
.Lh_c0:
	call	t_h_0
	mov	%r12d, %ecx
	jmp	.Lh_next
.Lh_c1:
	call	t_h_1
	xor	%ecx, %ecx
	jmp	.Lh_next
.Lh_c2:
	call	t_h_2
	mov	$1, %ecx
	jmp	.Lh_next
.Lh_c3:
	call	t_h_3
	mov	$2, %ecx
.Lh_next:
	dec	%ebx
	jnz	.Lh_loop
	pop	%r12
	pop	%rbp
	pop	%rbx
	ret
	.size	held, .-held

# Not read: MSVC /O2's region code from two comparisons, a cmov of 2 and a
# setae, so the index is 0..3 and there is no range check.
	.globl	region
	.type	region, @function
region:
	xor	%ecx, %ecx
	mov	$2, %edx
	cmp	%esi, %edi
	cmovae	%edx, %ecx
	xor	%eax, %eax
	cmp	%r8d, %edi
	setae	%al
	add	%eax, %ecx
	lea	.Limg_base(%rip), %rdx
	mov	(.Lr_jt-.Limg_base)(%rdx,%rcx,4), %eax
	add	%rdx, %rax
	jmp	*%rax
.Lr_c0:
	jmp	t_r_0
.Lr_c1:
	jmp	t_r_1
.Lr_c2:
	jmp	t_r_2
.Lr_c3:
	jmp	t_r_3
	.size	region, .-region

# Not read: clang 21's `sbb eax, -1` after a seta adds one less the carry
# (0..2), and a second seta makes it 0..3, through a table measured from
# itself.
	.globl	region_sbb
	.type	region_sbb, @function
region_sbb:
	xor	%eax, %eax
	cmp	%esi, %edi
	seta	%al
	cmp	%edx, %edi
	sbb	$-1, %eax
	xor	%ecx, %ecx
	cmp	%edx, %esi
	seta	%cl
	add	%ecx, %eax
	lea	.Ls_jt(%rip), %rcx
	movslq	(%rcx,%rax,4), %rax
	add	%rcx, %rax
	jmp	*%rax
.Ls_c0:
	jmp	t_s_0
.Ls_c1:
	jmp	t_s_1
.Ls_c2:
	jmp	t_s_2
.Ls_c3:
	jmp	t_s_3
	.size	region_sbb, .-region_sbb

# Not read: clang's Swift enum tag byte count, 0, 1, 2 or 4, from `lea` of
# twice a comparison plus two and two `cmov`s. The table runs to 4, and its
# entry 3 is selected by no value.
	.globl	region_hole
	.type	region_hole, @function
region_hole:
	xor	%eax, %eax
	cmp	%esi, %edi
	setae	%al
	lea	2(%rax,%rax), %eax
	mov	$1, %ecx
	cmp	%edx, %edi
	cmovae	%eax, %ecx
	xor	%eax, %eax
	cmp	%r8d, %edi
	cmovb	%eax, %ecx
	lea	.Lv_jt(%rip), %rdx
	movslq	(%rdx,%rcx,4), %rax
	add	%rdx, %rax
	jmp	*%rax
.Lv_c0:
	jmp	t_v_0
.Lv_c1:
	jmp	t_v_1
.Lv_c2:
	jmp	t_v_2
.Lv_none:
	jmp	t_v_3
.Lv_c4:
	jmp	t_v_4
	.size	region_hole, .-region_hole

# Not read: the latch the loop head's jnz comes from sets the bound register
# from another register, so the check's bound is not one constant.
	.globl	held_write
	.type	held_write, @function
held_write:
	push	%rbx
	push	%rbp
	push	%r12
	mov	%edi, %ecx
	mov	%esi, %ebx
	lea	.Limg_base(%rip), %rbp
	mov	$3, %r12d
.Lw_loop:
	cmp	%r12d, %ecx
	ja	.Lw_next
	mov	%ecx, %eax
	mov	(.Lw_jt-.Limg_base)(%rbp,%rax,4), %edx
	add	%rbp, %rdx
	jmp	*%rdx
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
.Lw_next:
	mov	%ebx, %r12d
	dec	%ebx
	jnz	.Lw_loop
	pop	%r12
	pop	%rbp
	pop	%rbx
	ret
	.size	held_write, .-held_write

# Not read: the check compares two registers neither of which indexes the
# table.
	.globl	held_other
	.type	held_other, @function
held_other:
	push	%rbp
	push	%r12
	mov	%edi, %ecx
	lea	.Limg_base(%rip), %rbp
	mov	$3, %r12d
	cmp	%r12d, %r8d
	ja	.Lo_out
	mov	%ecx, %eax
	mov	(.Lo_jt-.Limg_base)(%rbp,%rax,4), %edx
	add	%rbp, %rdx
	jmp	*%rdx
.Lo_c0:
	call	t_o_0
	jmp	.Lo_out
.Lo_c1:
	call	t_o_1
	jmp	.Lo_out
.Lo_c2:
	call	t_o_2
	jmp	.Lo_out
.Lo_c3:
	call	t_o_3
.Lo_out:
	pop	%r12
	pop	%rbp
	ret
	.size	held_other, .-held_other

# Not read: two branches of the latch enter the loop head, which is more than
# the bound's proof follows.
	.globl	held_two
	.type	held_two, @function
held_two:
	push	%rbx
	push	%rbp
	push	%r12
	mov	%edi, %ecx
	mov	%esi, %ebx
	lea	.Limg_base(%rip), %rbp
	mov	$3, %r12d
.Lt_loop:
	cmp	%r12d, %ecx
	ja	.Lt_next
	mov	%ecx, %eax
	mov	(.Lt_jt-.Limg_base)(%rbp,%rax,4), %edx
	add	%rbp, %rdx
	jmp	*%rdx
.Lt_c0:
	call	t_t_0
	jmp	.Lt_next
.Lt_c1:
	call	t_t_1
	jmp	.Lt_next
.Lt_c2:
	call	t_t_2
	jmp	.Lt_next
.Lt_c3:
	call	t_t_3
.Lt_next:
	test	%edx, %edx
	jz	.Lt_loop
	dec	%ebx
	jnz	.Lt_loop
	pop	%r12
	pop	%rbp
	pop	%rbx
	ret
	.size	held_two, .-held_two

# Not read: the bound register is set from an argument, not a constant.
	.globl	held_arg
	.type	held_arg, @function
held_arg:
	push	%rbp
	push	%r12
	mov	%edi, %ecx
	lea	.Limg_base(%rip), %rbp
	mov	%esi, %r12d
	cmp	%r12d, %ecx
	ja	.La_out
	mov	%ecx, %eax
	mov	(.La_jt-.Limg_base)(%rbp,%rax,4), %edx
	add	%rbp, %rdx
	jmp	*%rdx
.La_c0:
	call	t_a_0
	jmp	.La_out
.La_c1:
	call	t_a_1
	jmp	.La_out
.La_c2:
	call	t_a_2
	jmp	.La_out
.La_c3:
	call	t_a_3
.La_out:
	pop	%r12
	pop	%rbp
	ret
	.size	held_arg, .-held_arg

# Not read: a loaded byte is part of the index, so only its width would bound
# it.
	.globl	region_load
	.type	region_load, @function
region_load:
	movzbl	(%rsi), %eax
	xor	%ecx, %ecx
	cmp	%edx, %edi
	seta	%cl
	add	%ecx, %eax
	lea	.Limg_base(%rip), %rdx
	mov	(.Ll_jt-.Limg_base)(%rdx,%rax,4), %ecx
	add	%rdx, %rcx
	jmp	*%rcx
.Ll_c0:
	jmp	t_l_0
.Ll_c1:
	jmp	t_l_1
.Ll_c2:
	jmp	t_l_2
.Ll_c3:
	jmp	t_l_3
	.size	region_load, .-region_load

# Not read: a branch enters the index's computation and brings in a value no
# comparison bounds.
	.globl	region_join
	.type	region_join, @function
region_join:
	test	%edx, %edx
	jnz	.Lj_add
	xor	%eax, %eax
	cmp	%esi, %edi
	seta	%al
.Lj_add:
	xor	%ecx, %ecx
	cmp	%r8d, %edi
	seta	%cl
	add	%ecx, %eax
	lea	.Limg_base(%rip), %rdx
	mov	(.Lj_jt-.Limg_base)(%rdx,%rax,4), %ecx
	add	%rdx, %rcx
	jmp	*%rcx
.Lj_c0:
	jmp	t_j_0
.Lj_c1:
	jmp	t_j_1
.Lj_c2:
	jmp	t_j_2
.Lj_c3:
	jmp	t_j_3
	.size	region_join, .-region_join

	.irp	f, t_h_0, t_h_1, t_h_2, t_h_3, t_r_0, t_r_1, t_r_2, t_r_3, t_s_0, t_s_1, t_s_2, t_s_3, t_v_0, t_v_1, t_v_2, t_v_3, t_v_4, t_w_0, t_w_1, t_w_2, t_w_3, t_o_0, t_o_1, t_o_2, t_o_3, t_t_0, t_t_1, t_t_2, t_t_3, t_a_0, t_a_1, t_a_2, t_a_3, t_l_0, t_l_1, t_l_2, t_l_3, t_j_0, t_j_1, t_j_2, t_j_3
	.globl	\f
	.type	\f, @function
\f:
	nop
	ret
	.endr

# The tables, in the code section as MSVC places them, each followed by the
# next.
	.p2align 2
.Lh_jt:
	.long	.Lh_c0-.Limg_base, .Lh_c1-.Limg_base, .Lh_c2-.Limg_base, .Lh_c3-.Limg_base
.Lr_jt:
	.long	.Lr_c0-.Limg_base, .Lr_c1-.Limg_base, .Lr_c2-.Limg_base, .Lr_c3-.Limg_base
.Ls_jt:
	.long	.Ls_c0-.Ls_jt, .Ls_c1-.Ls_jt, .Ls_c2-.Ls_jt, .Ls_c3-.Ls_jt
.Lv_jt:
	.long	.Lv_c0-.Lv_jt, .Lv_c1-.Lv_jt, .Lv_c2-.Lv_jt, .Lv_none-.Lv_jt, .Lv_c4-.Lv_jt
.Lw_jt:
	.long	.Lw_c0-.Limg_base, .Lw_c1-.Limg_base, .Lw_c2-.Limg_base, .Lw_c3-.Limg_base
.Lo_jt:
	.long	.Lo_c0-.Limg_base, .Lo_c1-.Limg_base, .Lo_c2-.Limg_base, .Lo_c3-.Limg_base
.Lt_jt:
	.long	.Lt_c0-.Limg_base, .Lt_c1-.Limg_base, .Lt_c2-.Limg_base, .Lt_c3-.Limg_base
.La_jt:
	.long	.La_c0-.Limg_base, .La_c1-.Limg_base, .La_c2-.Limg_base, .La_c3-.Limg_base
.Ll_jt:
	.long	.Ll_c0-.Limg_base, .Ll_c1-.Limg_base, .Ll_c2-.Limg_base, .Ll_c3-.Limg_base
.Lj_jt:
	.long	.Lj_c0-.Limg_base, .Lj_c1-.Limg_base, .Lj_c2-.Limg_base, .Lj_c3-.Limg_base
	.long	.Lh_c0-.Limg_base, .Lh_c1-.Limg_base, .Lh_c2-.Limg_base, .Lh_c3-.Limg_base

# Appended after the tables, so the addresses above hold. MSVC /O2 with a
# `jae`: `cmp ecx, r12d; jae` sends r12d itself away, so the table has r12d
# entries, not r12d + 1. The word after the table is a case address measured
# from the same base, so a fifth entry read would be real code.
	.globl	held_jae
	.type	held_jae, @function
held_jae:
	push	%rbx
	push	%rbp
	push	%r12
	mov	%edi, %ecx
	mov	%esi, %ebx
	lea	.Limg_base(%rip), %rbp
	mov	$4, %r12d
.Lhj_loop:
	cmp	%r12d, %ecx
	jae	.Lhj_next
	mov	%ecx, %eax
	mov	(.Lhj_jt-.Limg_base)(%rbp,%rax,4), %edx
	add	%rbp, %rdx
	jmp	*%rdx
.Lhj_c0:
	call	t_hj_0
	mov	$3, %ecx
	jmp	.Lhj_next
.Lhj_c1:
	call	t_hj_1
	xor	%ecx, %ecx
	jmp	.Lhj_next
.Lhj_c2:
	call	t_hj_2
	mov	$1, %ecx
	jmp	.Lhj_next
.Lhj_c3:
	call	t_hj_3
	mov	$2, %ecx
.Lhj_next:
	dec	%ebx
	jnz	.Lhj_loop
	pop	%r12
	pop	%rbp
	pop	%rbx
	ret
.Lhj_c4:
	call	t_hj_4
	ret
	.size	held_jae, .-held_jae

	.irp	f, t_hj_0, t_hj_1, t_hj_2, t_hj_3, t_hj_4
	.globl	\f
	.type	\f, @function
\f:
	nop
	ret
	.endr

	.p2align 2
.Lhj_jt:
	.long	.Lhj_c0-.Limg_base, .Lhj_c1-.Limg_base, .Lhj_c2-.Limg_base, .Lhj_c3-.Limg_base
	.long	.Lhj_c4-.Limg_base
