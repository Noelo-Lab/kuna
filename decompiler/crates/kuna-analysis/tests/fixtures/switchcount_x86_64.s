# Jump tables sized by their range check, or with none by the table after
# them, laid out back to back the way compilers emit them. Every case body
# calls a routine with no symbol that nothing else reaches. The word after
# `t_jae`, and the fifth of `t_rel`, name `lone_ae` and `lone_re`, routines
# with no symbol that nothing reaches: a read that runs past a table's end
# takes them up as case bodies. `abs_*` jump through an absolute table the
# instruction names (`jmp *t(,%rax,8)`); `rel_jae` through a relative one it
# adds to its base. `abs_latch`, which nothing calls, dispatches again at its
# loop's latch, which one case body enters through an `and $1`.
#
# Build (binutils 2.38):
#   as -o switchcount_x86_64.o switchcount_x86_64.s
#   ld -Ttext=0x100000 --build-id=none -e _start -o switchcount_x86_64 switchcount_x86_64.o
	.text
	.globl	_start
	.type	_start, @function
_start:
	mov	$1, %edi
	call	abs_ja
	call	abs_open
	call	abs_jae
	call	rel_jae
	mov	$60, %eax
	syscall
	.size	_start, .-_start

# `cmp $3; ja`: four cases.
	.globl	abs_ja
	.type	abs_ja, @function
abs_ja:
	cmp	$3, %edi
	ja	.Lja_out
	mov	%edi, %eax
	jmp	*t_ja(,%rax,8)
.Lja_c0:
	call	.Lja_0
	ret
.Lja_c1:
	call	.Lja_1
	ret
.Lja_c2:
	call	.Lja_2
	ret
.Lja_c3:
	call	.Lja_3
	ret
.Lja_out:
	xor	%eax, %eax
	ret
	.size	abs_ja, .-abs_ja

# No range check (a `default` the compiler knows is unreachable): four
# cases, up to abs_jae's table.
	.globl	abs_open
	.type	abs_open, @function
abs_open:
	mov	%edi, %eax
	jmp	*t_open(,%rax,8)
.Lop_c0:
	call	.Lop_0
	ret
.Lop_c1:
	call	.Lop_1
	ret
.Lop_c2:
	call	.Lop_2
	ret
.Lop_c3:
	call	.Lop_3
	ret
	.size	abs_open, .-abs_open

# `cmp $4; jae`: four cases, not five.
	.globl	abs_jae
	.type	abs_jae, @function
abs_jae:
	cmp	$4, %edi
	jae	.Lae_out
	mov	%edi, %eax
	jmp	*t_jae(,%rax,8)
.Lae_c0:
	call	.Lae_0
	ret
.Lae_c1:
	call	.Lae_1
	ret
.Lae_c2:
	call	.Lae_2
	ret
.Lae_c3:
	call	.Lae_3
	ret
.Lae_out:
	xor	%eax, %eax
	ret
	.size	abs_jae, .-abs_jae

# `cmp $4; jae` ahead of a relative table: four cases, not five.
	.globl	rel_jae
	.type	rel_jae, @function
rel_jae:
	lea	t_rel(%rip), %rdx
	cmp	$4, %edi
	jae	.Lre_out
	mov	%edi, %eax
	movslq	(%rdx,%rax,4), %rax
	add	%rdx, %rax
	jmp	*%rax
.Lre_c0:
	call	.Lre_0
	ret
.Lre_c1:
	call	.Lre_1
	ret
.Lre_c2:
	call	.Lre_2
	ret
.Lre_c3:
	call	.Lre_3
	ret
.Lre_out:
	xor	%eax, %eax
	ret
	.size	rel_jae, .-rel_jae

# The routines the case bodies reach, one each, and none with a symbol.
	.irp	f, .Lja_0, .Lja_1, .Lja_2, .Lja_3, .Lop_0, .Lop_1, .Lop_2, .Lop_3, .Lae_0, .Lae_1, .Lae_2, .Lae_3, .Lre_0, .Lre_1, .Lre_2, .Lre_3
	.p2align 4
\f:
	push	%rbp
	mov	%rsp, %rbp
	pop	%rbp
	ret
	.endr

	.p2align 4
.Llone_ae:
	push	%rbp
	mov	%rsp, %rbp
	mov	$1, %eax
	pop	%rbp
	ret
	.p2align 4
.Llone_re:
	push	%rbp
	mov	%rsp, %rbp
	mov	$2, %eax
	pop	%rbp
	ret

# A loop over an absolute table that dispatches again at its latch, the way
# clang duplicates a loop switch's jump: the case falling into the latch ends
# `and $1`, which bounds only its own path. Four cases at both jumps.
	.globl	abs_latch
	.type	abs_latch, @function
abs_latch:
	cmp	$3, %edi
	ja	.Lla_out
	mov	%edi, %eax
	jmp	*t_latch(,%rax,8)
.Lla_c0:
	call	.Lla_0
	mov	$2, %eax
	jmp	.Lla_next
.Lla_c1:
	call	.Lla_1
	mov	$3, %eax
	jmp	.Lla_next
.Lla_c2:
	call	.Lla_2
	xor	%eax, %eax
	jmp	.Lla_next
.Lla_c3:
	call	.Lla_3
	mov	%esi, %eax
	and	$1, %eax
.Lla_next:
	dec	%edx
	je	.Lla_out
	mov	%eax, %eax
	jmp	*t_latch(,%rax,8)
.Lla_out:
	xor	%eax, %eax
	ret
	.size	abs_latch, .-abs_latch

	.irp	f, .Lla_0, .Lla_1, .Lla_2, .Lla_3
	.p2align 4
\f:
	push	%rbp
	mov	%rsp, %rbp
	pop	%rbp
	ret
	.endr

	.section	.rodata
	.p2align 3
t_ja:	.quad	.Lja_c0, .Lja_c1, .Lja_c2, .Lja_c3
t_open:	.quad	.Lop_c0, .Lop_c1, .Lop_c2, .Lop_c3
t_jae:	.quad	.Lae_c0, .Lae_c1, .Lae_c2, .Lae_c3
	.quad	.Llone_ae
	.p2align 2
t_rel:	.long	.Lre_c0-t_rel, .Lre_c1-t_rel, .Lre_c2-t_rel, .Lre_c3-t_rel
	.long	.Llone_re-t_rel
	.p2align 3
t_latch:	.quad	.Lla_c0, .Lla_c1, .Lla_c2, .Lla_c3
