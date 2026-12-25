# A switch over four values whose third row is code in a writable, not executable segment, as
# code is that a program makes executable at run time. The code's own check lets the row through.
# Build: clang --target=x86_64-linux-gnu -c guarded_row_x86_64.s -o g.o
#        ld.lld -static -e pick --build-id=none -o guarded_row_x86_64 g.o
	.intel_syntax noprefix
	.text
	.globl pick
	.type pick,@function
pick:	cmp edi, 3
	ja 9f
	mov eax, edi
	lea rdx, [rip + rows]
	jmp [rdx + rax*8]
0:	mov eax, 10
	ret
1:	mov eax, 11
	ret
3:	mov eax, 13
	ret
9:	mov eax, -1
	ret
	.size pick, .-pick
	.section .late, "aw", @progbits
late:	mov eax, 12
	ret
	.section .rodata
	.p2align 3
rows:	.quad 0b, 1b, late, 3b
