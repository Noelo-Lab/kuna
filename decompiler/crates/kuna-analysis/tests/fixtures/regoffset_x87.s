# x86-64: an x87 instruction, whose lift copies its address into the FPU's
# instruction pointer, and a move of an instruction's own address.
# x86_64-linux-gnu-as -o regoffset_x87.o regoffset_x87.s
# x86_64-linux-gnu-ld -Ttext=0x401000 -z max-page-size=4096 --build-id=none -e absolute -o regoffset_x87 regoffset_x87.o
.text
.globl absolute
.type absolute,@function
absolute:
 fabs
 ret
.size absolute,.-absolute
.globl own
.type own,@function
own:
 mov $own,%eax
 ret
.size own,.-own
