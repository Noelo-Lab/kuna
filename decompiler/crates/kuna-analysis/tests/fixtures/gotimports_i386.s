# gotimports.c, Debian GCC 12.2: gcc -O2 -fPIC -fno-plt -fno-builtin -fno-asynchronous-unwind-tables -S
# Linked with no libraries, so every import stays undefined and is called through its GOT slot.
	.file	"gotimports.c"
	.text
	.p2align 4
	.globl	later
	.type	later, @function
later:
	call	__x86.get_pc_thunk.cx
	addl	$_GLOBAL_OFFSET_TABLE_, %ecx
	pushl	%ebx
	subl	$8, %esp
	movl	16(%esp), %ebx
	movl	20(%esp), %edx
	movl	(%ebx), %eax
	movl	(%edx), %edx
	cmpl	%edx, %eax
	je	.L3
	subl	$8, %esp
	pushl	%edx
	pushl	%eax
	call	*elapsed@GOT(%ecx)
	fildl	4(%ebx)
	addl	$16, %esp
	addl	$8, %esp
	faddp	%st, %st(1)
	popl	%ebx
	ret
	.p2align 4,,10
	.p2align 3
.L3:
	addl	$8, %esp
	fldz
	popl	%ebx
	ret
	.size	later, .-later
	.p2align 4
	.globl	scaled_fmod
	.type	scaled_fmod, @function
scaled_fmod:
	call	__x86.get_pc_thunk.ax
	addl	$_GLOBAL_OFFSET_TABLE_, %eax
	subl	$12, %esp
	pushl	28(%esp)
	pushl	28(%esp)
	pushl	28(%esp)
	pushl	28(%esp)
	call	*fmod@GOT(%eax)
	fadd	%st(0), %st
	addl	$28, %esp
	ret
	.size	scaled_fmod, .-scaled_fmod
	.p2align 4
	.globl	minutes
	.type	minutes, @function
minutes:
	pushl	%ebx
	call	__x86.get_pc_thunk.bx
	addl	$_GLOBAL_OFFSET_TABLE_, %ebx
	subl	$16, %esp
	pushl	28(%esp)
	pushl	28(%esp)
	call	*difftime@GOT(%ebx)
	flds	.LC1@GOTOFF(%ebx)
	addl	$24, %esp
	popl	%ebx
	fdivrp	%st, %st(1)
	ret
	.size	minutes, .-minutes
	.p2align 4
	.globl	twice
	.type	twice, @function
twice:
	call	__x86.get_pc_thunk.ax
	addl	$_GLOBAL_OFFSET_TABLE_, %eax
	subl	$12, %esp
	pushl	$64
	pushl	$0
	pushl	$64
	pushl	28(%esp)
	call	*ext4@GOT(%eax)
	movl	$1, %eax
	addl	$28, %esp
	ret
	.size	twice, .-twice
	.section	.rodata.cst4,"aM",@progbits,4
	.align 4
.LC1:
	.long	1114636288
	.section	.text.__x86.get_pc_thunk.ax,"axG",@progbits,__x86.get_pc_thunk.ax,comdat
	.globl	__x86.get_pc_thunk.ax
	.hidden	__x86.get_pc_thunk.ax
	.type	__x86.get_pc_thunk.ax, @function
__x86.get_pc_thunk.ax:
	movl	(%esp), %eax
	ret
	.section	.text.__x86.get_pc_thunk.cx,"axG",@progbits,__x86.get_pc_thunk.cx,comdat
	.globl	__x86.get_pc_thunk.cx
	.hidden	__x86.get_pc_thunk.cx
	.type	__x86.get_pc_thunk.cx, @function
__x86.get_pc_thunk.cx:
	movl	(%esp), %ecx
	ret
	.section	.text.__x86.get_pc_thunk.bx,"axG",@progbits,__x86.get_pc_thunk.bx,comdat
	.globl	__x86.get_pc_thunk.bx
	.hidden	__x86.get_pc_thunk.bx
	.type	__x86.get_pc_thunk.bx, @function
__x86.get_pc_thunk.bx:
	movl	(%esp), %ebx
	ret
	.ident	"GCC: (Debian 12.2.0-14+deb12u1) 12.2.0"
	.section	.note.GNU-stack,"",@progbits
