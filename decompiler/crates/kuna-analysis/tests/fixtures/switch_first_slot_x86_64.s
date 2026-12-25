# A switch in a loop whose first index is a constant, as zlib's `inflateBack`
# enters its state machine. Until flow has decoded a case that leads back to the
# dispatch, the index is 0 and the bounds check is gone, so the destination is
# `table + *(int *)table`, computed from one word of `.rodata`.
#
#   zig cc -target x86_64-linux-gnu -nostdlib -static -g0 -Wl,-e,state \
#     -Wl,--build-id=none -o switch_first_slot_x86_64 switch_first_slot_x86_64.s
	.text
	.globl	state
	.type	state, @function
state:
	xorl	%ecx, %ecx
	movl	$0x3f3f, %eax
.Lnext:
	subl	$0x3f3f, %eax
	cmpl	$3, %eax
	ja	.Lout
	leaq	.Ltab(%rip), %rdx
	movslq	(%rdx,%rax,4), %rax
	addq	%rdx, %rax
	jmpq	*%rax
.L0:	addl	%edi, %ecx
	movl	$0x3f40, %eax
	jmp	.Lnext
.L1:	imull	%esi, %ecx
	movl	%r8d, %eax
	jmp	.Lnext
.L2:	subl	$9, %ecx
	movl	$0x3f42, %eax
	jmp	.Lnext
.L3:	xorl	%esi, %ecx
.Lout:	movl	%ecx, %eax
	ret
	.size	state, .-state
	.section .rodata, "a", @progbits
	.p2align 2
.Ltab:	.long	.L0-.Ltab, .L1-.Ltab, .L2-.Ltab, .L3-.Ltab
	.section .note.GNU-stack, "", @progbits
