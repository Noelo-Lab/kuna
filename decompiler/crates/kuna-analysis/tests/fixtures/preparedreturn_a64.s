// Each caller sets w0 to its return value, branches, and calls on the other arm.
	.file "preparedreturn_a64.s"
	.text
	.macro caller name, callee, after
	.globl \name
	.type \name,%function
\name:
	add w0,w0,w0,lsl 1
	cbnz w1,1f
	ret
1:	stp x29,x30,[sp,-16]!
	mov x29,sp
	bl \callee
	\after
	ldp x29,x30,[sp],16
	ret
	.size \name,.-\name
	.endm

	caller early, quiet, "mov w0,0"     // quiet takes nothing
	caller counted, bump, "mov w0,0"    // bump works on a global and takes nothing
	caller reads, take, "mov w0,0"      // take stores w0
	caller used, quiet, "add w0,w0,1"   // the caller reads what quiet hands back

// d0 is the floating-point return register and the first floating-point
// argument register: record stores it, and no general-purpose register.
	.globl stored
	.type stored,%function
stored:
	fmov d30,#3.0
	fmul d0,d0,d30
	cbnz w0,1f
	ret
1:	stp x29,x30,[sp,-16]!
	mov x29,sp
	bl record
	movi d0,#0
	ldp x29,x30,[sp],16
	ret
	.size stored,.-stored

	.hidden record
	.type record,%function
record:
	adrp x1,total
	str d0,[x1,:lo12:total]
	ret
	.size record,.-record

// The value waits in w19 and is copied to w0 on each arm: the copy on the
// calling arm places it for the call, though reset overwrites w0.
	.globl copied
	.type copied,%function
copied:
	stp x29,x30,[sp,-32]!
	mov x29,sp
	str x19,[sp,16]
	add w19,w0,w0,lsl 1
	cbnz w1,1f
	mov w0,w19
	ldr x19,[sp,16]
	ldp x29,x30,[sp],32
	ret
1:	mov w0,w19
	bl reset
	mov w0,0
	ldr x19,[sp,16]
	ldp x29,x30,[sp],32
	ret
	.size copied,.-copied

	.hidden reset
	.type reset,%function
reset:
	adrp x1,counter
	mov w0,0
	str w0,[x1,:lo12:counter]
	ret
	.size reset,.-reset

	.hidden quiet
	.type quiet,%function
quiet:
	ret
	.size quiet,.-quiet

	.hidden bump
	.type bump,%function
bump:
	adrp x1,counter
	ldr w2,[x1,:lo12:counter]
	add w2,w2,1
	str w2,[x1,:lo12:counter]
	ret
	.size bump,.-bump

	.hidden take
	.type take,%function
take:
	adrp x1,counter
	str w0,[x1,:lo12:counter]
	ret
	.size take,.-take

	.bss
	.balign 4
counter:
	.word 0
	.balign 8
total:
	.xword 0
