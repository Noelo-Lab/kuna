/* PowerPC64 ELFv1 functions with the fill an assembler puts between them. The
   entry `driver` calls every function. Each leaf opens with two `nop`s, as a
   function does once the linker drops its TOC setup, so a run of fill shares
   their fingerprint. The fill behind `short` ends in the group-ending
   `ori 2,2,0` of POWER7 and later, and the fill behind `after` in POWER6's
   `ori 1,1,0`. */
.abiversion 1
.macro descriptor name
.section ".opd","aw"
.balign 8
.globl \name
.type \name,@function
\name:
.quad .Lentry\@,.TOC.@tocbase,0
.text
.balign 4
.Lentry\@:
.L\name:
.endm

descriptor driver
mflr 0
stdu 1,-128(1)
std 0,16(1)
.irp n,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24
bl .Lleaf\n
.endr
bl .Lshort
bl .Lafter
bl .Llast
ld 0,16(1)
addi 1,1,128
mtlr 0
blr
.size driver,.-.Ldriver

.macro leaf n
descriptor leaf\n
nop
nop
li 3,\n
blr
.size leaf\n,16
.endm

.irp n,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24
leaf \n
.endr

descriptor short
blr
.size short,4
nop
nop
ori 2,2,0

descriptor after
li 3,3
blr
.size after,8
nop
nop
ori 1,1,0

descriptor last
li 3,4
blr
.size last,8
