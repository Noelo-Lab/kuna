// passthrough_userop_aarch64: wrappers that hand registers on untouched to
// callees that read them past a user op.
//
// lab16 is libtiff's TIFFCIELab16ToXYZ in miniature: it stores through x5,
// then through x4 and x6 after `scvtf s1, s1, #8`, the fixed-point
// conversion AArch64 lifts to a user op with an output (`CALLOTHER 0xcc`).
// lab forwards x0, x4, x5 and x6 untouched, as libtiff's TIFFCIELabToXYZ
// does, so all seven are lab16's arguments.
//
// fenced stores through x3, then through x2 only after `dmb ish`, a user op
// with no output, and trapped through x2 only after `svc #0`, whose kernel
// reads registers no operand names: the entry walk still ends there, so the x2
// their wrappers leave untouched is not taken on that walk's word, and the x3
// behind it, which is, cannot be placed without it: the call refuses x3, with
// a warning, and its list is incomplete.
	.text
	.globl	lab16
	.type	lab16,%function
lab16:
	ucvtf	s0, w1
	str	s0, [x5]
	fmov	s1, w2
	scvtf	s1, s1, #8
	str	s1, [x4]
	fmov	s2, w3
	scvtf	s2, s2, #8
	ldr	s3, [x0]
	fadd	s2, s2, s3
	str	s2, [x6]
	ret
	.size	lab16, .-lab16

	.globl	lab
	.type	lab,%function
lab:
	add	w1, w1, w1, lsl #8
	lsl	w2, w2, #8
	lsl	w3, w3, #8
	b	lab16
	.size	lab, .-lab

	.globl	fenced
	.type	fenced,%function
fenced:
	str	w1, [x3]
	dmb	ish
	str	w1, [x2]
	ldr	w0, [x0]
	ret
	.size	fenced, .-fenced

	.globl	fenced_fwd
	.type	fenced_fwd,%function
fenced_fwd:
	add	w1, w1, #1
	b	fenced
	.size	fenced_fwd, .-fenced_fwd

	.globl	trapped
	.type	trapped,%function
trapped:
	str	w1, [x3]
	mov	x8, #64
	svc	#0
	str	w1, [x2]
	ret
	.size	trapped, .-trapped

	.globl	trapped_fwd
	.type	trapped_fwd,%function
trapped_fwd:
	add	w1, w1, #1
	b	trapped
	.size	trapped_fwd, .-trapped_fwd
