# Jump tables whose range check compares the index's value where the code
# holds it in another register (issue #2226): clang checks `lea -0x49(%r9),%eax`
# with `cmp $7,%al` and recomputes the index with `add $-0x49,%r9d` after
# reusing eax, and a check of another value sits between. Every case body
# calls a routine nothing else reaches, and each table is followed by the
# next, so a read past a table's end reaches code at addresses that are not
# instruction starts.
#
# Build (binutils 2.38):
#   as -o byteguard_x86_64.o byteguard_x86_64.s
#   ld -Ttext=0x100000 --build-id=none -e _start -o byteguard_x86_64 byteguard_x86_64.o
	.text
	.globl	_start
	.type	_start, @function
_start:
	call	near_other
	call	near_wrap
	call	near_dword
	call	far_other
	call	far_wide
	call	far_wrap
	call	far_join
	call	two_sided
	mov	$60, %eax
	syscall
	.size	_start, .-_start

# Read, eight cases: the byte check `cmp $7,%al` on `lea -0x49(%r9),%eax`
# bounds the index `add $-0x49,%r9d` recomputes from the `movzbl`, although
# `cmp $0x40,%r11` on another value sits nearer the jump (Fedora's build of
# libLLVM's PPCTargetLowering::LowerAsmOperandForConstraint).
	.globl	near_other
	.type	near_other, @function
near_other:
	push	%rbp
	mov	%rsp, %rbp
	push	%r14
	push	%rbx
	movzbl	(%rcx), %r9d
	lea	-0x49(%r9), %eax
	cmp	$0x7, %al
	ja	.Lno_def
	mov	0x18(%rsi), %eax
	cmp	$0x24, %eax
	je	.Lno_ok
	cmp	$0xc, %eax
	jne	.Lno_def
.Lno_ok:
	mov	0x58(%rsi), %rax
	mov	0x20(%rax), %r11d
	cmp	$0x40, %r11
	ja	.Lno_def
	mov	0x18(%rax), %rbx
.Lno_idx:
	add	$-0x49, %r9d
	lea	.Lno_jt(%rip), %rcx
	movslq	(%rcx,%r9,4), %r9
	add	%rcx, %r9
	notrack jmp	*%r9
.Lno_c0:
	call	t_no_0
	jmp	.Lno_ret
.Lno_c1:
	call	t_no_1
	jmp	.Lno_ret
.Lno_c2:
	call	t_no_2
	jmp	.Lno_ret
.Lno_c3:
	call	t_no_3
	jmp	.Lno_ret
.Lno_c4:
	call	t_no_4
	jmp	.Lno_ret
.Lno_c5:
	call	t_no_5
	jmp	.Lno_ret
.Lno_c6:
	call	t_no_6
	jmp	.Lno_ret
.Lno_c7:
	call	t_no_7
	jmp	.Lno_ret
.Lno_def:
	xor	%eax, %eax
.Lno_ret:
	pop	%rbx
	pop	%r14
	pop	%rbp
	ret
	.size	near_other, .-near_other

# Not read: `lea 5(%r9)` wraps the byte, so `cmp $7,%al` lets 251 to 255
# through as well, and `cmp $0x40,%r11` nearer the jump compares another value.
	.globl	near_wrap
	.type	near_wrap, @function
near_wrap:
	push	%rbp
	mov	%rsp, %rbp
	push	%r14
	push	%rbx
	movzbl	(%rcx), %r9d
	lea	0x5(%r9), %eax
	cmp	$0x7, %al
	ja	.Lnw_def
	mov	0x18(%rsi), %eax
	cmp	$0x24, %eax
	je	.Lnw_ok
	cmp	$0xc, %eax
	jne	.Lnw_def
.Lnw_ok:
	mov	0x58(%rsi), %rax
	mov	0x20(%rax), %r11d
	cmp	$0x40, %r11
	ja	.Lnw_def
	mov	0x18(%rax), %rbx
.Lnw_idx:
	add	$0x5, %r9d
	lea	.Lnw_jt(%rip), %rcx
	movslq	(%rcx,%r9,4), %r9
	add	%rcx, %r9
	notrack jmp	*%r9
.Lnw_c0:
	call	t_nw_0
	jmp	.Lnw_ret
.Lnw_c1:
	call	t_nw_1
	jmp	.Lnw_ret
.Lnw_c2:
	call	t_nw_2
	jmp	.Lnw_ret
.Lnw_c3:
	call	t_nw_3
	jmp	.Lnw_ret
.Lnw_c4:
	call	t_nw_4
	jmp	.Lnw_ret
.Lnw_c5:
	call	t_nw_5
	jmp	.Lnw_ret
.Lnw_c6:
	call	t_nw_6
	jmp	.Lnw_ret
.Lnw_c7:
	call	t_nw_7
	jmp	.Lnw_ret
.Lnw_def:
	xor	%eax, %eax
.Lnw_ret:
	pop	%rbx
	pop	%r14
	pop	%rbp
	ret
	.size	near_wrap, .-near_wrap

# Read, eight cases: the same with the check on the whole recomputed value
# (`cmp $7,%eax`).
	.globl	near_dword
	.type	near_dword, @function
near_dword:
	push	%rbp
	mov	%rsp, %rbp
	push	%r14
	push	%rbx
	movzbl	(%rcx), %r9d
	lea	-0x49(%r9), %eax
	cmp	$0x7, %eax
	ja	.Lnd_def
	mov	0x18(%rsi), %eax
	cmp	$0x24, %eax
	je	.Lnd_ok
	cmp	$0xc, %eax
	jne	.Lnd_def
.Lnd_ok:
	mov	0x58(%rsi), %rax
	mov	0x20(%rax), %r11d
	cmp	$0x40, %r11
	ja	.Lnd_def
	mov	0x18(%rax), %rbx
.Lnd_idx:
	add	$-0x49, %r9d
	lea	.Lnd_jt(%rip), %rcx
	movslq	(%rcx,%r9,4), %r9
	add	%rcx, %r9
	notrack jmp	*%r9
.Lnd_c0:
	call	t_nd_0
	jmp	.Lnd_ret
.Lnd_c1:
	call	t_nd_1
	jmp	.Lnd_ret
.Lnd_c2:
	call	t_nd_2
	jmp	.Lnd_ret
.Lnd_c3:
	call	t_nd_3
	jmp	.Lnd_ret
.Lnd_c4:
	call	t_nd_4
	jmp	.Lnd_ret
.Lnd_c5:
	call	t_nd_5
	jmp	.Lnd_ret
.Lnd_c6:
	call	t_nd_6
	jmp	.Lnd_ret
.Lnd_c7:
	call	t_nd_7
	jmp	.Lnd_ret
.Lnd_def:
	xor	%eax, %eax
.Lnd_ret:
	pop	%rbx
	pop	%r14
	pop	%rbp
	ret
	.size	near_dword, .-near_dword

# Read, eight cases: the byte check past sixteen instructions, with the
# `cmp $0x40` and a branch from inside the run between it and the jump
# (Ubuntu's build).
	.globl	far_other
	.type	far_other, @function
far_other:
	push	%rbp
	mov	%rsp, %rbp
	push	%r14
	push	%rbx
	movzbl	(%rcx), %r9d
	lea	-0x49(%r9), %eax
	cmp	$0x7, %al
	ja	.Lfo_def
	mov	0x18(%rsi), %eax
	cmp	$0x24, %eax
	je	.Lfo_ok
	cmp	$0xc, %eax
	jne	.Lfo_def
.Lfo_ok:
	mov	0x58(%rsi), %rax
	mov	0x20(%rax), %r11d
	cmp	$0x40, %r11
	ja	.Lfo_def
	mov	0x18(%rax), %rbx
	mov	%r11d, %eax
	neg	%al
	mov	%rcx, %r8
	mov	%eax, %ecx
	shl	%cl, %rbx
	sar	%cl, %rbx
	mov	%r8, %rcx
	test	%r11, %r11
	cmove	%r11, %rbx
.Lfo_idx:
	add	$-0x49, %r9d
	lea	.Lfo_jt(%rip), %rcx
	movslq	(%rcx,%r9,4), %r9
	add	%rcx, %r9
	notrack jmp	*%r9
.Lfo_c0:
	call	t_fo_0
	jmp	.Lfo_ret
.Lfo_c1:
	call	t_fo_1
	jmp	.Lfo_ret
.Lfo_c2:
	call	t_fo_2
	jmp	.Lfo_ret
.Lfo_c3:
	call	t_fo_3
	jmp	.Lfo_ret
.Lfo_c4:
	call	t_fo_4
	jmp	.Lfo_ret
.Lfo_c5:
	call	t_fo_5
	jmp	.Lfo_ret
.Lfo_c6:
	call	t_fo_6
	jmp	.Lfo_ret
.Lfo_c7:
	call	t_fo_7
	jmp	.Lfo_ret
.Lfo_def:
	xor	%eax, %eax
.Lfo_ret:
	pop	%rbx
	pop	%r14
	pop	%rbp
	ret
	.size	far_other, .-far_other

# Not read: the index is a 32-bit load, which a byte check does not bound.
	.globl	far_wide
	.type	far_wide, @function
far_wide:
	push	%rbp
	mov	%rsp, %rbp
	push	%r14
	push	%rbx
	mov	(%rcx), %r9d
	lea	-0x49(%r9), %eax
	cmp	$0x7, %al
	ja	.Lfw_def
	mov	0x18(%rsi), %eax
	cmp	$0x24, %eax
	je	.Lfw_ok
	cmp	$0xc, %eax
	jne	.Lfw_def
.Lfw_ok:
	mov	0x58(%rsi), %rax
	mov	0x20(%rax), %r11d
	cmp	$0x40, %r11
	ja	.Lfw_def
	mov	0x18(%rax), %rbx
	mov	%r11d, %eax
	neg	%al
	mov	%rcx, %r8
	mov	%eax, %ecx
	shl	%cl, %rbx
	sar	%cl, %rbx
	mov	%r8, %rcx
	test	%r11, %r11
	cmove	%r11, %rbx
.Lfw_idx:
	add	$-0x49, %r9d
	lea	.Lfw_jt(%rip), %rcx
	movslq	(%rcx,%r9,4), %r9
	add	%rcx, %r9
	notrack jmp	*%r9
.Lfw_c0:
	call	t_fw_0
	jmp	.Lfw_ret
.Lfw_c1:
	call	t_fw_1
	jmp	.Lfw_ret
.Lfw_c2:
	call	t_fw_2
	jmp	.Lfw_ret
.Lfw_c3:
	call	t_fw_3
	jmp	.Lfw_ret
.Lfw_c4:
	call	t_fw_4
	jmp	.Lfw_ret
.Lfw_c5:
	call	t_fw_5
	jmp	.Lfw_ret
.Lfw_c6:
	call	t_fw_6
	jmp	.Lfw_ret
.Lfw_c7:
	call	t_fw_7
	jmp	.Lfw_ret
.Lfw_def:
	xor	%eax, %eax
.Lfw_ret:
	pop	%rbx
	pop	%r14
	pop	%rbp
	ret
	.size	far_wide, .-far_wide

# Not read: the wrapping byte check past sixteen instructions.
	.globl	far_wrap
	.type	far_wrap, @function
far_wrap:
	push	%rbp
	mov	%rsp, %rbp
	push	%r14
	push	%rbx
	movzbl	(%rcx), %r9d
	lea	0x5(%r9), %eax
	cmp	$0x7, %al
	ja	.Lfp_def
	mov	0x18(%rsi), %eax
	cmp	$0x24, %eax
	je	.Lfp_ok
	cmp	$0xc, %eax
	jne	.Lfp_def
.Lfp_ok:
	mov	0x58(%rsi), %rax
	mov	0x20(%rax), %r11d
	cmp	$0x40, %r11
	ja	.Lfp_def
	mov	0x18(%rax), %rbx
	mov	%r11d, %eax
	neg	%al
	mov	%rcx, %r8
	mov	%eax, %ecx
	shl	%cl, %rbx
	sar	%cl, %rbx
	mov	%r8, %rcx
	test	%r11, %r11
	cmove	%r11, %rbx
.Lfp_idx:
	add	$0x5, %r9d
	lea	.Lfp_jt(%rip), %rcx
	movslq	(%rcx,%r9,4), %r9
	add	%rcx, %r9
	notrack jmp	*%r9
.Lfp_c0:
	call	t_fp_0
	jmp	.Lfp_ret
.Lfp_c1:
	call	t_fp_1
	jmp	.Lfp_ret
.Lfp_c2:
	call	t_fp_2
	jmp	.Lfp_ret
.Lfp_c3:
	call	t_fp_3
	jmp	.Lfp_ret
.Lfp_c4:
	call	t_fp_4
	jmp	.Lfp_ret
.Lfp_c5:
	call	t_fp_5
	jmp	.Lfp_ret
.Lfp_c6:
	call	t_fp_6
	jmp	.Lfp_ret
.Lfp_c7:
	call	t_fp_7
	jmp	.Lfp_ret
.Lfp_def:
	xor	%eax, %eax
.Lfp_ret:
	pop	%rbx
	pop	%r14
	pop	%rbp
	ret
	.size	far_wrap, .-far_wrap

# Not read: a path that loads another index jumps in between the byte check
# and the jump.
	.globl	far_join
	.type	far_join, @function
far_join:
	push	%rbp
	mov	%rsp, %rbp
	push	%r14
	push	%rbx
	test	%rdx, %rdx
	je	.Lfj_side
	movzbl	(%rcx), %r9d
	lea	-0x49(%r9), %eax
	cmp	$0x7, %al
	ja	.Lfj_def
	mov	0x18(%rsi), %eax
	cmp	$0x24, %eax
	je	.Lfj_ok
	cmp	$0xc, %eax
	jne	.Lfj_def
.Lfj_ok:
	mov	0x58(%rsi), %rax
	mov	0x20(%rax), %r11d
	cmp	$0x40, %r11
	ja	.Lfj_def
	mov	0x18(%rax), %rbx
	mov	%r11d, %eax
	neg	%al
	mov	%rcx, %r8
	mov	%eax, %ecx
	shl	%cl, %rbx
	sar	%cl, %rbx
	mov	%r8, %rcx
	test	%r11, %r11
	cmove	%r11, %rbx
.Lfj_idx:
	add	$-0x49, %r9d
	lea	.Lfj_jt(%rip), %rcx
	movslq	(%rcx,%r9,4), %r9
	add	%rcx, %r9
	notrack jmp	*%r9
.Lfj_c0:
	call	t_fj_0
	jmp	.Lfj_ret
.Lfj_c1:
	call	t_fj_1
	jmp	.Lfj_ret
.Lfj_c2:
	call	t_fj_2
	jmp	.Lfj_ret
.Lfj_c3:
	call	t_fj_3
	jmp	.Lfj_ret
.Lfj_c4:
	call	t_fj_4
	jmp	.Lfj_ret
.Lfj_c5:
	call	t_fj_5
	jmp	.Lfj_ret
.Lfj_c6:
	call	t_fj_6
	jmp	.Lfj_ret
.Lfj_c7:
	call	t_fj_7
	jmp	.Lfj_ret
.Lfj_def:
	xor	%eax, %eax
.Lfj_ret:
	pop	%rbx
	pop	%r14
	pop	%rbp
	ret
.Lfj_side:
	mov	(%rdx), %r9d
	jmp	.Lfj_idx
	.size	far_join, .-far_join

# Read, eight cases: `cmp $0x49,%al; jb` above `cmp $0x50,%al; ja` on a copy
# of the byte bound the index `add $-0x49,%r9d` between them, under the near
# `cmp $0x40,%r11`.
	.globl	two_sided
	.type	two_sided, @function
two_sided:
	push	%rbp
	mov	%rsp, %rbp
	push	%r14
	push	%rbx
	movzbl	(%rcx), %r9d
	mov	%r9d, %eax
	cmp	$0x49, %al
	jb	.Lts_def
	cmp	$0x50, %al
	ja	.Lts_def
	mov	0x18(%rsi), %eax
	cmp	$0x24, %eax
	je	.Lts_ok
	cmp	$0xc, %eax
	jne	.Lts_def
.Lts_ok:
	mov	0x58(%rsi), %rax
	mov	0x20(%rax), %r11d
	cmp	$0x40, %r11
	ja	.Lts_def
	mov	0x18(%rax), %rbx
.Lts_idx:
	add	$-0x49, %r9d
	lea	.Lts_jt(%rip), %rcx
	movslq	(%rcx,%r9,4), %r9
	add	%rcx, %r9
	notrack jmp	*%r9
.Lts_c0:
	call	t_ts_0
	jmp	.Lts_ret
.Lts_c1:
	call	t_ts_1
	jmp	.Lts_ret
.Lts_c2:
	call	t_ts_2
	jmp	.Lts_ret
.Lts_c3:
	call	t_ts_3
	jmp	.Lts_ret
.Lts_c4:
	call	t_ts_4
	jmp	.Lts_ret
.Lts_c5:
	call	t_ts_5
	jmp	.Lts_ret
.Lts_c6:
	call	t_ts_6
	jmp	.Lts_ret
.Lts_c7:
	call	t_ts_7
	jmp	.Lts_ret
.Lts_def:
	xor	%eax, %eax
.Lts_ret:
	pop	%rbx
	pop	%r14
	pop	%rbp
	ret
	.size	two_sided, .-two_sided

	.irp	f, t_no_0, t_no_1, t_no_2, t_no_3, t_no_4, t_no_5, t_no_6, t_no_7, t_nw_0, t_nw_1, t_nw_2, t_nw_3, t_nw_4, t_nw_5, t_nw_6, t_nw_7, t_nd_0, t_nd_1, t_nd_2, t_nd_3, t_nd_4, t_nd_5, t_nd_6, t_nd_7, t_fo_0, t_fo_1, t_fo_2, t_fo_3, t_fo_4, t_fo_5, t_fo_6, t_fo_7, t_fw_0, t_fw_1, t_fw_2, t_fw_3, t_fw_4, t_fw_5, t_fw_6, t_fw_7, t_fp_0, t_fp_1, t_fp_2, t_fp_3, t_fp_4, t_fp_5, t_fp_6, t_fp_7, t_fj_0, t_fj_1, t_fj_2, t_fj_3, t_fj_4, t_fj_5, t_fj_6, t_fj_7, t_ts_0, t_ts_1, t_ts_2, t_ts_3, t_ts_4, t_ts_5, t_ts_6, t_ts_7
	.globl	\f
	.type	\f, @function
\f:
	nop
	ret
	.endr

# Read, eight entries: `cmp $5,%al` on `lea -0x4b(%r9),%eax` lets the index
# `add $-0x49,%r9d` be 2 to 7, so the table's first two entries, which go to
# the default, are never taken, but the table still has them (Wine's scrrun
# checks `lea -2(%rcx),%eax; cmp $6,%ax` above `movzwl %cx,%eax`). Not
# called from _start, and placed after the callees.
	.globl	unused_head
	.type	unused_head, @function
unused_head:
	push	%rbp
	mov	%rsp, %rbp
	push	%r14
	push	%rbx
	movzbl	(%rcx), %r9d
	lea	-0x4b(%r9), %eax
	cmp	$0x5, %al
	ja	.Luh_def
	mov	0x18(%rsi), %eax
	cmp	$0x24, %eax
	je	.Luh_ok
	cmp	$0xc, %eax
	jne	.Luh_def
.Luh_ok:
	mov	0x58(%rsi), %rax
	mov	0x20(%rax), %r11d
	cmp	$0x40, %r11
	ja	.Luh_def
	mov	0x18(%rax), %rbx
.Luh_idx:
	add	$-0x49, %r9d
	lea	.Luh_jt(%rip), %rcx
	movslq	(%rcx,%r9,4), %r9
	add	%rcx, %r9
	notrack jmp	*%r9
.Luh_c2:
	call	t_uh_2
	jmp	.Luh_ret
.Luh_c3:
	call	t_uh_3
	jmp	.Luh_ret
.Luh_c4:
	call	t_uh_4
	jmp	.Luh_ret
.Luh_c5:
	call	t_uh_5
	jmp	.Luh_ret
.Luh_c6:
	call	t_uh_6
	jmp	.Luh_ret
.Luh_c7:
	call	t_uh_7
	jmp	.Luh_ret
.Luh_def:
	xor	%eax, %eax
.Luh_ret:
	pop	%rbx
	pop	%r14
	pop	%rbp
	ret
	.size	unused_head, .-unused_head

	.irp	f, t_uh_2, t_uh_3, t_uh_4, t_uh_5, t_uh_6, t_uh_7
	.globl	\f
	.type	\f, @function
\f:
	nop
	ret
	.endr

# Read, four cases, as before: `cmp $-5,%edx; jae` on `lea -0x3f(%rcx),%edx`
# sends five values away and lets every other through, so the index's own
# check bounds nothing, and nor does its count, past the table cap. The table
# is read as far as its entries are code, to the word after it (clang 21's
# libclang-cpp, whose 26-entry table is indexed by the `and $0x7f` less 0x2b).
# Not called from _start; its table sits in .text so the tables above keep
# their reads.
	.globl	wide_open
	.type	wide_open, @function
wide_open:
	mov	0x1c(%rdi), %eax
	mov	%eax, %ecx
	and	$0x7f, %ecx
	lea	-0x3f(%rcx), %edx
	cmp	$-5, %edx
	jae	.Lwo_def
	add	$-0x2b, %ecx
	lea	.Lwo_jt(%rip), %rax
	movslq	(%rax,%rcx,4), %rcx
	add	%rax, %rcx
	notrack jmp	*%rcx
.Lwo_c0:
	call	t_wo_0
	jmp	.Lwo_ret
.Lwo_c1:
	call	t_wo_1
	jmp	.Lwo_ret
.Lwo_c2:
	call	t_wo_2
	jmp	.Lwo_ret
.Lwo_c3:
	call	t_wo_3
	jmp	.Lwo_ret
.Lwo_def:
	xor	%eax, %eax
.Lwo_ret:
	ret
	.p2align	2
.Lwo_jt:
	.long	.Lwo_c0-.Lwo_jt, .Lwo_c1-.Lwo_jt, .Lwo_c2-.Lwo_jt, .Lwo_c3-.Lwo_jt
	.long	0x7fff0000
	.size	wide_open, .-wide_open

	.irp	f, t_wo_0, t_wo_1, t_wo_2, t_wo_3
	.globl	\f
	.type	\f, @function
\f:
	nop
	ret
	.endr

	.section	.rodata
	.p2align	2
.Luh_jt:
	.long	.Luh_def-.Luh_jt, .Luh_def-.Luh_jt, .Luh_c2-.Luh_jt, .Luh_c3-.Luh_jt, .Luh_c4-.Luh_jt, .Luh_c5-.Luh_jt, .Luh_c6-.Luh_jt, .Luh_c7-.Luh_jt
.Lts_jt:
	.long	.Lts_c0-.Lts_jt, .Lts_c1-.Lts_jt, .Lts_c2-.Lts_jt, .Lts_c3-.Lts_jt, .Lts_c4-.Lts_jt, .Lts_c5-.Lts_jt, .Lts_c6-.Lts_jt, .Lts_c7-.Lts_jt
.Lno_jt:
	.long	.Lno_c0-.Lno_jt, .Lno_c1-.Lno_jt, .Lno_c2-.Lno_jt, .Lno_c3-.Lno_jt, .Lno_c4-.Lno_jt, .Lno_c5-.Lno_jt, .Lno_c6-.Lno_jt, .Lno_c7-.Lno_jt
.Lnw_jt:
	.long	.Lnw_c0-.Lnw_jt, .Lnw_c1-.Lnw_jt, .Lnw_c2-.Lnw_jt, .Lnw_c3-.Lnw_jt, .Lnw_c4-.Lnw_jt, .Lnw_c5-.Lnw_jt, .Lnw_c6-.Lnw_jt, .Lnw_c7-.Lnw_jt
.Lnd_jt:
	.long	.Lnd_c0-.Lnd_jt, .Lnd_c1-.Lnd_jt, .Lnd_c2-.Lnd_jt, .Lnd_c3-.Lnd_jt, .Lnd_c4-.Lnd_jt, .Lnd_c5-.Lnd_jt, .Lnd_c6-.Lnd_jt, .Lnd_c7-.Lnd_jt
.Lfo_jt:
	.long	.Lfo_c0-.Lfo_jt, .Lfo_c1-.Lfo_jt, .Lfo_c2-.Lfo_jt, .Lfo_c3-.Lfo_jt, .Lfo_c4-.Lfo_jt, .Lfo_c5-.Lfo_jt, .Lfo_c6-.Lfo_jt, .Lfo_c7-.Lfo_jt
.Lfw_jt:
	.long	.Lfw_c0-.Lfw_jt, .Lfw_c1-.Lfw_jt, .Lfw_c2-.Lfw_jt, .Lfw_c3-.Lfw_jt, .Lfw_c4-.Lfw_jt, .Lfw_c5-.Lfw_jt, .Lfw_c6-.Lfw_jt, .Lfw_c7-.Lfw_jt
.Lfp_jt:
	.long	.Lfp_c0-.Lfp_jt, .Lfp_c1-.Lfp_jt, .Lfp_c2-.Lfp_jt, .Lfp_c3-.Lfp_jt, .Lfp_c4-.Lfp_jt, .Lfp_c5-.Lfp_jt, .Lfp_c6-.Lfp_jt, .Lfp_c7-.Lfp_jt
.Lfj_jt:
	.long	.Lfj_c0-.Lfj_jt, .Lfj_c1-.Lfj_jt, .Lfj_c2-.Lfj_jt, .Lfj_c3-.Lfj_jt, .Lfj_c4-.Lfj_jt, .Lfj_c5-.Lfj_jt, .Lfj_c6-.Lfj_jt, .Lfj_c7-.Lfj_jt
