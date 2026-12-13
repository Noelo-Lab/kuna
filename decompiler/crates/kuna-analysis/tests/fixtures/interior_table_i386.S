# interior_table_i386: an i386 function, `disp`, that jumps through a table it
# reads at an index and then offsets by a register, so the walk cannot follow
# it. Its two cases, `c0` and `c1`, open with the prologue the 24 `f*`
# functions share, so the gap walk accepts them; each pushes a message and
# calls `sink`. Past the table, still inside `disp`, are bytes that decode as
# the same prologue pushing `blob_message` and calling `decoy`. Nothing reads
# them; only the table before them says they are not code.
# Build: as --32 -o a.o interior_table_i386.S
#        ld -m elf_i386 -static -e _start -o interior_table_i386 a.o
	.text
	.macro FN name, value
	.globl \name
	.type \name,@function
\name:
	push %ebp
	mov %esp,%ebp
	push $\value
	call sink
	add $4,%esp
	pop %ebp
	ret
	.size \name, .-\name
	.endm

	.globl sink
	.type sink,@function
sink:
	push %ebp
	mov %esp,%ebp
	mov 8(%ebp),%eax
	pop %ebp
	ret
	.size sink, .-sink

	.globl decoy
	.type decoy,@function
decoy:
	push %ebp
	mov %esp,%ebp
	pop %ebp
	ret
	.size decoy, .-decoy

	.globl disp
	.type disp,@function
disp:
	push %ebp
	mov %esp,%ebp
	push %ebx
	mov 8(%ebp),%eax
	mov 12(%ebp),%ebx
	mov table(,%eax,4),%edx
	add %ebx,%edx
	jmp *%edx
	.p2align 4
c0:
	push %ebp
	mov %esp,%ebp
	sub $8,%esp
	push $message0
	call sink
	add $4,%esp
	leave
	pop %ebx
	ret
	.p2align 4
c1:
	push %ebp
	mov %esp,%ebp
	sub $8,%esp
	push $message1
	call sink
	add $4,%esp
	leave
	pop %ebx
	ret
	.p2align 4
table:
	.long c0, c1, c0, c1
	.p2align 4
	.byte 0x55, 0x89, 0xe5, 0x83, 0xec, 0x08
	.byte 0x68
	.long blob_message
	.byte 0xe8
	.long decoy - (. + 4)
	.byte 0xc9, 0xc3
	.long 0x11223344, 0x55667788
	.size disp, .-disp

	FN f00, 0
	FN f01, 1
	FN f02, 2
	FN f03, 3
	FN f04, 4
	FN f05, 5
	FN f06, 6
	FN f07, 7
	FN f08, 8
	FN f09, 9
	FN f10, 10
	FN f11, 11
	FN f12, 12
	FN f13, 13
	FN f14, 14
	FN f15, 15
	FN f16, 16
	FN f17, 17
	FN f18, 18
	FN f19, 19
	FN f20, 20
	FN f21, 21
	FN f22, 22
	FN f23, 23

	.globl _start
	.type _start,@function
_start:
	push $0
	push $1
	call disp
	call f00
	call f01
	call f02
	call f03
	call f04
	call f05
	call f06
	call f07
	call f08
	call f09
	call f10
	call f11
	call f12
	call f13
	call f14
	call f15
	call f16
	call f17
	call f18
	call f19
	call f20
	call f21
	call f22
	call f23
	add $8,%esp
	mov $1,%eax
	xor %ebx,%ebx
	int $0x80
	.size _start, .-_start

	.section .rodata
message0:
	.asciz "case zero message"
message1:
	.asciz "case one message"
blob_message:
	.asciz "blob message"
