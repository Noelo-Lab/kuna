# Fixed ELFv2 entries. The absolute low half 0x3000 and the relative
# offsets 0x2d80 (read_far) and 0x2d60 (write_far) land in .rodata.
#   powerpc64le-linux-gnu-as -mpower8 -o toc_offset.o toc_offset_ppc64le.s
#   powerpc64le-linux-gnu-ld --build-id=none -z max-page-size=0x1000 \
#     -e read_far -Ttext=0x280 --section-start=.rodata=0x2d00 \
#     --section-start=.got=0x1b000 --section-start=.data=0x22000 \
#     -o toc_offset_ppc64le toc_offset.o toc_entry_ppc64le.so
	.abiversion 2
	.text
	.globl read_far
	.type read_far,@function
read_far:
	addis 2,12,.TOC.-read_far@ha
	addi 2,2,.TOC.-read_far@l
	.localentry read_far,.-read_far
	ld 3,value@toc(2)
	blr
	# The CLI test can replace the first return with a li.
	blr
	.space 12
	.size read_far,.-read_far
	.globl write_far
	.type write_far,@function
write_far:
	# Keep the relative form even after linking.
	addis 2,12,2
	addi 2,2,0x2d60
	.localentry write_far,.-write_far
	blr
	.space 20
	.size write_far,.-write_far
	.section .rodata
	.space 0x308
	.data
	.type value,@object
value:	.quad 1
	.size value,.-value
	# A relocation the CLI test can redirect to either instruction.
	.quad word
