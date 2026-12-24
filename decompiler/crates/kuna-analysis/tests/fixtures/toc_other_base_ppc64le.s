# Code of another module inside an image, as an embedded executable has it: its
# entry pairs state a base 0x10000 below the image's, and `other_save` saves r2
# in the slot the ABI keeps for it, as any function that calls through a register
# may. `caller` calls its local entry, and in the stripped file nothing else names
# it, so no pair is in the body the walk reads.
# Nothing here reads through the image's TOC pointer but `own`.
#
#   powerpc64le-linux-gnu-as -mpower8 -o toc_other_base_ppc64le.o toc_other_base_ppc64le.s
#   powerpc64le-linux-gnu-ld -shared -s --build-id=none --no-toc-optimize -z max-page-size=0x1000 \
#       -o toc_other_base_ppc64le.so toc_other_base_ppc64le.o
	.abiversion 2
	.macro func name, below
	.globl \name
	.type \name,@function
\name:
	addis 2,12,.TOC.-\name-\below@ha
	addi 2,2,.TOC.-\name-\below@l
	.localentry \name,.-\name
	.endm
	.text
	.hidden other_save
func other_save, 0x10000
	mflr 0
	std 0,16(1)
	std 2,24(1)
	stdu 1,-32(1)
	lwz 3,word@toc(2)
	mtctr 12
	bctrl
	ld 2,24(1)
	addi 1,1,32
	ld 0,16(1)
	mtlr 0
	blr
	.size other_save,.-other_save

func caller, 0x10000
	mflr 0
	std 0,16(1)
	stdu 1,-32(1)
	bl other_save
	addi 1,1,32
	ld 0,16(1)
	mtlr 0
	blr
	.size caller,.-caller

func own, 0
	lwz 3,word@toc(2)
	blr
	.size own,.-own

	.data
	.globl word
	.type word,@object
word:	.quad 1
	.size word,.-word
