# A displacement from a register against the same number used as an address,
# linked as a shared object, at fixed addresses, and as a shared object whose
# code the loader relocates (one more word of .text holding an address).
# powerpc-linux-gnu-as -mppc -o regoffset_ppc32.o regoffset_ppc32.s
# powerpc-linux-gnu-ld -shared -Ttext=0x10000 -Tdata=0x3000 -z max-page-size=4096 --build-id=none -o regoffset_ppc32.so regoffset_ppc32.o
# powerpc-linux-gnu-ld -Ttext=0x10000 -Tdata=0x3000 -z max-page-size=4096 --build-id=none -e field -o regoffset_ppc32 regoffset_ppc32.o
# (cat regoffset_ppc32.s; printf '.text\n.long field\n') | powerpc-linux-gnu-as -mppc -o regoffset_ppc32_textrel.o -
# powerpc-linux-gnu-ld -shared -Ttext=0x10000 -Tdata=0x3000 -z max-page-size=4096 --build-id=none -o regoffset_ppc32_textrel.so regoffset_ppc32_textrel.o
.text
.globl field
.type field,@function
field:
 lhz 3,0x3268(3)
 blr
.size field,.-field
.globl absolute
.type absolute,@function
absolute:
 lhz 3,0x3268(0)
 blr
.size absolute,.-absolute
.globl field_address
.type field_address,@function
field_address:
 addi 3,3,0x3268
 blr
.size field_address,.-field_address
.globl constant
.type constant,@function
constant:
 li 3,0x3268
 blr
.size constant,.-constant
# sym@ha and sym@l of a symbol below 32 KiB: the high half is zero
.globl pair
.type pair,@function
pair:
 lis 9,0
 lhz 3,0x3268(9)
 blr
.size pair,.-pair
.data
.space 4096,0
