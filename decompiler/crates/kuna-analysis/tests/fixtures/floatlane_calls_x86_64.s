# floatlane_calls_x86_64.o: clang -c floatlane_calls_x86_64.s (clang 14).
# The gcc -O2 shapes of
#   float narrow(double *d) { return (float)*d; }
#   float fromint(int i) { return (float)i; }
#   float sel(int i, int j) { if (j > 2) return fromint(i); return (float)j; }
#   float pick(double *d, int i) { if (i) return narrow(d); return 0.0f; }
# narrow and fromint clear xmm0 before writing its low lane, and sel and pick
# clear it on their other path, so each heritages the whole 16-byte xmm0
# around its tail call.
	.intel_syntax noprefix
	.text
	.globl narrow
	.type narrow, @function
narrow:
	pxor xmm0, xmm0
	cvtsd2ss xmm0, QWORD PTR [rdi]
	ret
	.globl fromint
	.type fromint, @function
fromint:
	pxor xmm0, xmm0
	cvtsi2ss xmm0, edi
	ret
	.globl sel
	.type sel, @function
sel:
	cmp esi, 2
	jg .Lsel
	pxor xmm0, xmm0
	cvtsi2ss xmm0, esi
	ret
.Lsel:
	jmp fromint
	.globl pick
	.type pick, @function
pick:
	test esi, esi
	jne .Lpick
	pxor xmm0, xmm0
	ret
.Lpick:
	jmp narrow
