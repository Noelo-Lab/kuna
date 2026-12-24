# A displacement from a register against one from the zero register, in a shared object.
# clang --target=mips-linux-gnu -c regoffset_mips32.s -o regoffset_mips32.o
# ld.lld -shared -Ttext=0x10000 --section-start=.data=0x3000 -z max-page-size=4096 --build-id=none -o regoffset_mips32.so regoffset_mips32.o
.text
.set noreorder
.globl field
.type field,@function
field:
 lhu $2,0x3268($4)
 jr $31
 nop
.size field,.-field
.globl absolute
.type absolute,@function
absolute:
 lhu $2,0x3268($0)
 jr $31
 nop
.size absolute,.-absolute
.globl slot_field
.type slot_field,@function
slot_field:
 jr $31
 lhu $2,0x3268($4)
.size slot_field,.-slot_field
.data
.space 4096,0
