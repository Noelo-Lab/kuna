# MIPS32 `pref` and an unpaired `lwl` at a displacement from a register, in a
# shared object that maps the number.
# clang --target=mips-linux-gnu -c -o regoffset_pref_mips32.o regoffset_pref_mips32.s
# ld.lld -shared -Ttext=0x10000 --section-start=.data=0x3000 -z max-page-size=4096 --build-id=none -o regoffset_pref_mips32.so regoffset_pref_mips32.o
.set noreorder
.text
.globl hint
.type hint,@function
hint:
 pref 0,0x3268($4)
 jr $31
 nop
.size hint,.-hint
.globl left
.type left,@function
left:
 lwl $2,0x3268($4)
 jr $31
 nop
.size left,.-left
.data
.space 4096,0
