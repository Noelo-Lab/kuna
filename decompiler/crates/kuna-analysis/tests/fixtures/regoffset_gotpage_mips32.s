# The low half of an address below 0x8000, whose GOT page is 0, against a
# displacement of the same size from an argument, in a shared object.
# clang --target=mips-linux-gnu -c regoffset_gotpage_mips32.s -o regoffset_gotpage_mips32.o
# ld.lld -shared -Ttext=0x2000 --section-start=.rodata=0x3000 -z max-page-size=4096 --build-id=none -o regoffset_gotpage_mips32.so regoffset_gotpage_mips32.o
.text
.set noreorder
.type helper,@function
helper:
 jr $31
 li $2,7
.size helper,.-helper
.globl callback
.type callback,@function
callback:
 .cpload $25
 lw $2,%got(helper)($28)
 jr $31
 addiu $2,$2,%lo(helper)
.size callback,.-callback
.globl lookup
.type lookup,@function
lookup:
 .cpload $25
 lw $2,%got(table)($28)
 sll $4,$4,1
 beqz $5,1f
 addu $2,$2,$4
 lhu $2,%lo(table)($2)
1:
 jr $31
 nop
.size lookup,.-lookup
.globl field
.type field,@function
field:
 .cpload $25
 lw $2,%got(table)($28)
 lw $3,0($4)
 jr $31
 lhu $2,0x3268($3)
.size field,.-field
.section .rodata,"a"
.space 0x268,0
table:
 .hword 1,2,3,4
