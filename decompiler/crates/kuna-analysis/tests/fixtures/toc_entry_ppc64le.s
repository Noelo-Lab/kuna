# A global entry whose low half is zero: the TOC base is exactly 0x10000 past
# the function, so the pair is `addis r2,r12,1; addi r2,r2,0`.
#
#   powerpc64le-linux-gnu-as -mpower8 -o toc_entry_ppc64le.o toc_entry_ppc64le.s
#   powerpc64le-linux-gnu-ld -shared --build-id=none -z max-page-size=0x1000 \
#       -Ttext=0x10000 --section-start=.got=0x18000 --section-start=.data=0x19000 \
#       -o toc_entry_ppc64le.so toc_entry_ppc64le.o
	.abiversion 2
	.text
	.globl round
	.type round,@function
round:
	addis 2,12,.TOC.-round@ha
	addi 2,2,.TOC.-round@l
	.localentry round,.-round
	ld 3,word@toc(2)
	blr
	.size round,.-round
	.data
	.globl word
	.type word,@object
word:	.quad 1
	.size word,.-word
