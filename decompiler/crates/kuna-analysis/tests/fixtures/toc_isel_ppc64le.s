# A conditional select of r2 is not a copy of it: r9 is r5 when the
# condition is false, so the load through r9 is no read of `slots`. The
# second load, through r2, is. Decoded only under a language that has
# `isel` (`--target PowerPC:LE:64:A2ALT`).
#
#   powerpc64le-linux-gnu-as -mpower8 -o toc_isel_ppc64le.o toc_isel_ppc64le.s
#   powerpc64le-linux-gnu-ld -shared --build-id=none -z max-page-size=0x1000 \
#       -o toc_isel_ppc64le.so toc_isel_ppc64le.o
	.abiversion 2
	.text
	.globl selected
	.type selected,@function
selected:
	addis 2,12,.TOC.-selected@ha
	addi 2,2,.TOC.-selected@l
	.localentry selected,.-selected
	cmpdi 4,0
	iseleq 9,2,5
	ld 3,slots@toc(9)
	ld 4,slots+8@toc(2)
	blr
	.size selected,.-selected
	.data
	.globl slots
	.type slots,@object
slots:	.quad 1,2
	.size slots,.-slots
