# passthrough_userop_x86_64: wrappers that hand registers on untouched to
# callees that read them past a user op.
#
# lab16 stores through r9, then through r8 after `crc32l`, which x86-64 lifts
# to a user op with an output (`CALLOTHER 0xe1`). lab forwards rdi, r8 and r9
# untouched, so all six are lab16's arguments.
#
# trapped stores through rcx, then through rdx only after `syscall`, whose
# kernel reads registers no operand names: the entry walk still ends there, so
# the rdx its wrapper leaves untouched is not taken on that walk's word, and the
# rcx behind it, which is, cannot be placed without it: the call refuses rcx,
# with a warning, and its list is incomplete.
	.text
	.globl	lab16
	.type	lab16,@function
lab16:
	movl	%esi, (%r9)
	movl	%edx, %eax
	crc32l	%ecx, %eax
	addl	(%rdi), %eax
	movl	%eax, (%r8)
	ret
	.size	lab16, .-lab16

	.globl	lab
	.type	lab,@function
lab:
	imull	$0x101, %esi, %esi
	shll	$8, %edx
	shll	$8, %ecx
	jmp	lab16
	.size	lab, .-lab

	.globl	trapped
	.type	trapped,@function
trapped:
	movl	%esi, (%rcx)
	movl	$39, %eax
	syscall
	movl	%esi, (%rdx)
	movl	(%rdi), %eax
	ret
	.size	trapped, .-trapped

	.globl	trapped_fwd
	.type	trapped_fwd,@function
trapped_fwd:
	addl	$1, %esi
	jmp	trapped
	.size	trapped_fwd, .-trapped_fwd
