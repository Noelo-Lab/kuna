# The page of an address below 0x8000 loaded in a branch's delay slot and
# completed at the branch's target, past another write of the register.
# clang --target=mips-linux-gnu -c regoffset_gotpath_mips32.s -o regoffset_gotpath_mips32.o
# ld.lld -shared -Ttext=0x2000 --section-start=.rodata=0x3000 -z max-page-size=4096 --build-id=none -o regoffset_gotpath_mips32.so regoffset_gotpath_mips32.o
.text
.set noreorder
.globl pick
.type pick,@function
pick:
 .cpload $25
 beqz $4,1f
 lw $5,%got(str)($28)
 li $5,1
 jr $31
 move $2,$5
1:
 jr $31
 addiu $2,$5,%lo(str)
.size pick,.-pick
.section .rodata,"a"
.space 0x268,0
str:
 .asciz "a string below 0x8000"
