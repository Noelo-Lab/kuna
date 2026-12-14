# Jump tables from issue #1824's third follow-up (`listing/kuna_switchflow.rs`):
# MSVC's switch whose `default` body is also one of its own table's targets
# (selector values inside the table's range with no case of their own), and
# whose `default` body runs an `if (a && b && c) { ...; continue; }` chain
# ahead of a second switch on the same base. The `default` body's head is
# entered by the first switch's `ja` and by its table jump right below it,
# and the three failed tests of the chain enter the second dispatch. A plain
# first table (`shared_plain`) and a byte-index one (`shared_map`) are read;
# three read nothing: a run that loads the second table's base between the
# `ja` and the table jump (`shared_write`), a run another branch enters
# between them (`shared_entered`), and a case body that loads another base
# and jumps into the `default` body (`shared_case`). Every second-switch case
# body calls a routine with no symbol that nothing else reaches, so a table
# the walk misses is a missing call edge and a missing function.
#
# Build (binutils 2.38):
#   as -o switchflow5_x86_64.o switchflow5_x86_64.s
#   ld -Ttext=0x100000 --build-id=none -e shared_plain -o switchflow5_x86_64 switchflow5_x86_64.o
	.text
# The base MSVC measures its tables from (`__ImageBase`), which is no table:
# int3 padding ahead of the first function.
.Limg_base:
	.fill	16, 1, 0xcc

# MSVC /O2 `default_shared_plain`: a plain table over 8..13 whose entries for
# 10 and 12 are the `default` body.
	.globl	shared_plain
	.type	shared_plain, @function
shared_plain:
	push	%rbx
	push	%r15
	lea	.Limg_base(%rip), %r15
	xor	%ebx, %ebx
.Lp_loop:
	movzbl	(%rdi,%rbx,4), %r9d
	lea	-8(%r9), %eax
	cmp	$5, %eax
	ja	.Lp_def
	mov	(.Lp_jt1-.Limg_base)(%r15,%rax,4), %edx
	add	%r15, %rdx
	jmp	*%rdx
.Lp_a0:
	call	t_pa_0
	jmp	.Lp_next
.Lp_a1:
	call	t_pa_1
	jmp	.Lp_next
.Lp_a2:
	call	t_pa_2
	jmp	.Lp_next
.Lp_a3:
	call	t_pa_3
	jmp	.Lp_next
.Lp_def:
	cmpb	$0, 1(%rdi,%rbx,4)
	je	.Lp_disp
	test	%esi, %esi
	jle	.Lp_disp
	cmpb	$0, 2(%rdi,%rbx,4)
	je	.Lp_disp
	call	branch_a
	jmp	.Lp_next
.Lp_disp:
	cmp	$3, %r9d
	ja	.Lp_next
	mov	(.Lp_jt2-.Limg_base)(%r15,%r9,4), %eax
	add	%r15, %rax
	jmp	*%rax
.Lp_b0:
	call	.Lpb_0
	jmp	.Lp_next
.Lp_b1:
	call	.Lpb_1
	jmp	.Lp_next
.Lp_b2:
	call	.Lpb_2
	jmp	.Lp_next
.Lp_b3:
	call	.Lpb_3
.Lp_next:
	inc	%ebx
	cmp	$16, %ebx
	jl	.Lp_loop
	pop	%r15
	pop	%rbx
	ret
	.size	shared_plain, .-shared_plain

# MSVC /O2 `default_shared_bytemap`: a byte table over 8..17 maps 10, 11, 15
# and 16 to entry 4, the `default` body.
	.globl	shared_map
	.type	shared_map, @function
shared_map:
	push	%rbx
	push	%r15
	lea	.Limg_base(%rip), %r15
	xor	%ebx, %ebx
.Lm_loop:
	movzbl	(%rdi,%rbx,4), %r9d
	lea	-8(%r9), %eax
	cmp	$9, %eax
	ja	.Lm_def
	movzbl	(.Lm_map-.Limg_base)(%r15,%rax), %eax
	mov	(.Lm_jt1-.Limg_base)(%r15,%rax,4), %edx
	add	%r15, %rdx
	jmp	*%rdx
.Lm_a0:
	call	t_ma_0
	jmp	.Lm_next
.Lm_a1:
	call	t_ma_1
	jmp	.Lm_next
.Lm_a2:
	call	t_ma_2
	jmp	.Lm_next
.Lm_a3:
	call	t_ma_3
	jmp	.Lm_next
.Lm_def:
	cmpb	$0, 1(%rdi,%rbx,4)
	je	.Lm_disp
	test	%esi, %esi
	jle	.Lm_disp
	cmpb	$0, 2(%rdi,%rbx,4)
	je	.Lm_disp
	call	branch_a
	jmp	.Lm_next
.Lm_disp:
	cmp	$3, %r9d
	ja	.Lm_next
	mov	(.Lm_jt2-.Limg_base)(%r15,%r9,4), %eax
	add	%r15, %rax
	jmp	*%rax
.Lm_b0:
	call	.Lmb_0
	jmp	.Lm_next
.Lm_b1:
	call	.Lmb_1
	jmp	.Lm_next
.Lm_b2:
	call	.Lmb_2
	jmp	.Lm_next
.Lm_b3:
	call	.Lmb_3
.Lm_next:
	inc	%ebx
	cmp	$16, %ebx
	jl	.Lm_loop
	pop	%r15
	pop	%rbx
	ret
	.size	shared_map, .-shared_map

# Not read: the second table's base (r14) is loaded again between the `ja`
# and the table jump, so it depends on which of them entered the `default`
# body.
	.globl	shared_write
	.type	shared_write, @function
shared_write:
	push	%rbx
	push	%r14
	push	%r15
	lea	.Limg_base(%rip), %r15
	lea	.Limg_base(%rip), %r14
	xor	%ebx, %ebx
.Lw_loop:
	movzbl	(%rdi,%rbx,4), %r9d
	lea	-8(%r9), %eax
	cmp	$5, %eax
	ja	.Lw_def
	lea	sink(%rip), %r14
	mov	(.Lw_jt1-.Limg_base)(%r15,%rax,4), %edx
	add	%r15, %rdx
	jmp	*%rdx
.Lw_a0:
	call	t_wa_0
	jmp	.Lw_next
.Lw_a1:
	call	t_wa_1
	jmp	.Lw_next
.Lw_a2:
	call	t_wa_2
	jmp	.Lw_next
.Lw_a3:
	call	t_wa_3
	jmp	.Lw_next
.Lw_def:
	cmpb	$0, 1(%rdi,%rbx,4)
	je	.Lw_disp
	test	%esi, %esi
	jle	.Lw_disp
	cmpb	$0, 2(%rdi,%rbx,4)
	je	.Lw_disp
	call	branch_a
	jmp	.Lw_next
.Lw_disp:
	cmp	$3, %r9d
	ja	.Lw_next
	mov	(.Lw_jt2-.Limg_base)(%r14,%r9,4), %eax
	add	%r14, %rax
	jmp	*%rax
.Lw_b0:
	call	.Lwb_0
	jmp	.Lw_next
.Lw_b1:
	call	.Lwb_1
	jmp	.Lw_next
.Lw_b2:
	call	.Lwb_2
	jmp	.Lw_next
.Lw_b3:
	call	.Lwb_3
.Lw_next:
	inc	%ebx
	cmp	$16, %ebx
	jl	.Lw_loop
	pop	%r15
	pop	%r14
	pop	%rbx
	ret
	.size	shared_write, .-shared_write

# Not read: a path that loads another base into r14 enters the run between
# the `ja` and the table jump.
	.globl	shared_entered
	.type	shared_entered, @function
shared_entered:
	push	%rbx
	push	%r14
	push	%r15
	lea	.Limg_base(%rip), %r15
	lea	.Limg_base(%rip), %r14
	xor	%ebx, %ebx
.Le_loop:
	movzbl	(%rdi,%rbx,4), %r9d
	lea	-8(%r9), %eax
	test	%edx, %edx
	jne	.Le_side
	cmp	$5, %eax
	ja	.Le_def
.Le_mid:
	mov	(.Le_jt1-.Limg_base)(%r15,%rax,4), %ecx
	add	%r15, %rcx
	jmp	*%rcx
.Le_side:
	lea	sink(%rip), %r14
	and	$3, %eax
	jmp	.Le_mid
.Le_a0:
	call	t_ea_0
	jmp	.Le_next
.Le_a1:
	call	t_ea_1
	jmp	.Le_next
.Le_a2:
	call	t_ea_2
	jmp	.Le_next
.Le_a3:
	call	t_ea_3
	jmp	.Le_next
.Le_def:
	cmpb	$0, 1(%rdi,%rbx,4)
	je	.Le_disp
	test	%esi, %esi
	jle	.Le_disp
	cmpb	$0, 2(%rdi,%rbx,4)
	je	.Le_disp
	call	branch_a
	jmp	.Le_next
.Le_disp:
	cmp	$3, %r9d
	ja	.Le_next
	mov	(.Le_jt2-.Limg_base)(%r14,%r9,4), %eax
	add	%r14, %rax
	jmp	*%rax
.Le_b0:
	call	.Leb_0
	jmp	.Le_next
.Le_b1:
	call	.Leb_1
	jmp	.Le_next
.Le_b2:
	call	.Leb_2
	jmp	.Le_next
.Le_b3:
	call	.Leb_3
.Le_next:
	inc	%ebx
	cmp	$16, %ebx
	jl	.Le_loop
	pop	%r15
	pop	%r14
	pop	%rbx
	ret
	.size	shared_entered, .-shared_entered

# Not read: one case body loads another base into r14 and jumps into the
# `default` body, a third branch into it from outside the run.
	.globl	shared_case
	.type	shared_case, @function
shared_case:
	push	%rbx
	push	%r14
	push	%r15
	lea	.Limg_base(%rip), %r15
	lea	.Limg_base(%rip), %r14
	xor	%ebx, %ebx
.Lc_loop:
	movzbl	(%rdi,%rbx,4), %r9d
	lea	-8(%r9), %eax
	cmp	$5, %eax
	ja	.Lc_def
	mov	(.Lc_jt1-.Limg_base)(%r15,%rax,4), %edx
	add	%r15, %rdx
	jmp	*%rdx
.Lc_a0:
	call	t_ca_0
	jmp	.Lc_next
.Lc_a1:
	call	t_ca_1
	jmp	.Lc_next
.Lc_a2:
	call	t_ca_2
	jmp	.Lc_next
.Lc_a3:
	call	t_ca_3
	lea	sink(%rip), %r14
	jmp	.Lc_def
.Lc_def:
	cmpb	$0, 1(%rdi,%rbx,4)
	je	.Lc_disp
	test	%esi, %esi
	jle	.Lc_disp
	cmpb	$0, 2(%rdi,%rbx,4)
	je	.Lc_disp
	call	branch_a
	jmp	.Lc_next
.Lc_disp:
	cmp	$3, %r9d
	ja	.Lc_next
	mov	(.Lc_jt2-.Limg_base)(%r14,%r9,4), %eax
	add	%r14, %rax
	jmp	*%rax
.Lc_b0:
	call	.Lcb_0
	jmp	.Lc_next
.Lc_b1:
	call	.Lcb_1
	jmp	.Lc_next
.Lc_b2:
	call	.Lcb_2
	jmp	.Lc_next
.Lc_b3:
	call	.Lcb_3
.Lc_next:
	inc	%ebx
	cmp	$16, %ebx
	jl	.Lc_loop
	pop	%r15
	pop	%r14
	pop	%rbx
	ret
	.size	shared_case, .-shared_case

	.globl	branch_a
	.type	branch_a, @function
branch_a:
	ret

	.irp	f, t_pa_0, t_pa_1, t_pa_2, t_pa_3, t_ma_0, t_ma_1, t_ma_2, t_ma_3, t_wa_0, t_wa_1, t_wa_2, t_wa_3, t_ea_0, t_ea_1, t_ea_2, t_ea_3, t_ca_0, t_ca_1, t_ca_2, t_ca_3
	.globl	\f
	.type	\f, @function
\f:
	nop
	ret
	.endr

# The second switches' callees, with no symbol: only a read table reaches them.
	.irp	f, .Lpb_0, .Lpb_1, .Lpb_2, .Lpb_3, .Lmb_0, .Lmb_1, .Lmb_2, .Lmb_3, .Lwb_0, .Lwb_1, .Lwb_2, .Lwb_3, .Leb_0, .Leb_1, .Leb_2, .Leb_3, .Lcb_0, .Lcb_1, .Lcb_2, .Lcb_3
	.p2align 4
\f:
	lea	1(%rdi), %eax
	ret
	.endr

# The tables, in the code section as MSVC places them: a byte table right
# after the jump table it indexes.
	.p2align 2
.Lp_jt1:
	.long	.Lp_a0-.Limg_base, .Lp_a1-.Limg_base, .Lp_def-.Limg_base
	.long	.Lp_a2-.Limg_base, .Lp_def-.Limg_base, .Lp_a3-.Limg_base
.Lp_jt2:
	.long	.Lp_b0-.Limg_base, .Lp_b1-.Limg_base, .Lp_b2-.Limg_base, .Lp_b3-.Limg_base
.Lm_jt1:
	.long	.Lm_a0-.Limg_base, .Lm_a1-.Limg_base, .Lm_a2-.Limg_base, .Lm_a3-.Limg_base
	.long	.Lm_def-.Limg_base
.Lm_map:
	.byte	0, 1, 4, 4, 2, 3, 0, 4, 4, 1
	.p2align 2
.Lm_jt2:
	.long	.Lm_b0-.Limg_base, .Lm_b1-.Limg_base, .Lm_b2-.Limg_base, .Lm_b3-.Limg_base
.Lw_jt1:
	.long	.Lw_a0-.Limg_base, .Lw_a1-.Limg_base, .Lw_def-.Limg_base
	.long	.Lw_a2-.Limg_base, .Lw_def-.Limg_base, .Lw_a3-.Limg_base
.Lw_jt2:
	.long	.Lw_b0-.Limg_base, .Lw_b1-.Limg_base, .Lw_b2-.Limg_base, .Lw_b3-.Limg_base
.Le_jt1:
	.long	.Le_a0-.Limg_base, .Le_a1-.Limg_base, .Le_def-.Limg_base
	.long	.Le_a2-.Limg_base, .Le_def-.Limg_base, .Le_a3-.Limg_base
.Le_jt2:
	.long	.Le_b0-.Limg_base, .Le_b1-.Limg_base, .Le_b2-.Limg_base, .Le_b3-.Limg_base
.Lc_jt1:
	.long	.Lc_a0-.Limg_base, .Lc_a1-.Limg_base, .Lc_def-.Limg_base
	.long	.Lc_a2-.Limg_base, .Lc_def-.Limg_base, .Lc_a3-.Limg_base
.Lc_jt2:
	.long	.Lc_b0-.Limg_base, .Lc_b1-.Limg_base, .Lc_b2-.Limg_base, .Lc_b3-.Limg_base

	.bss
	.p2align 2
sink:
	.zero	4
