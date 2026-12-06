# Each caller sets r3 to its return value, branches, and calls on the other arm.
	.file "preparedreturn_ppc32_calls.s"
	.text
	.macro caller name, callee, after
	.globl \name
	.type \name,@function
\name:
	mulli 3,3,3
	cmpwi 4,0
	bne 1f
	blr
1:	stwu 1,-16(1)
	mflr 0
	stw 0,20(1)
	bl \callee
	lwz 0,20(1)
	\after
	addi 1,1,16
	mtlr 0
	blr
	.size \name,.-\name
	.endm

	caller early, quiet, "li 3,0"       # quiet takes nothing
	caller relayed, relay, "li 3,0"     # relay hands r3 on to quiet, which leaves it for what follows
	caller reads, take, "li 3,0"        # take reads r3
	caller outside, ext_note@plt, "li 3,0"  # no body to read
	caller used, quiet, "addi 3,3,1"    # the caller reads what quiet hands back

# r3 is the return value on one arm and the first of two arguments on the other.
	.globl second
	.type second,@function
second:
	mulli 3,3,3
	cmpwi 4,0
	bne 1f
	blr
1:	stwu 1,-16(1)
	mflr 0
	stw 0,20(1)
	li 4,5
	bl later
	lwz 0,20(1)
	li 3,0
	addi 1,1,16
	mtlr 0
	blr
	.size second,.-second

# The value is computed on the calling arm only.
	.globl forcall
	.type forcall,@function
forcall:
	cmpwi 4,0
	beq 1f
	stwu 1,-16(1)
	mflr 0
	stw 0,20(1)
	mulli 3,3,3
	bl quiet
	lwz 0,20(1)
	li 3,1
	addi 1,1,16
	mtlr 0
	blr
1:	li 3,0
	blr
	.size forcall,.-forcall

# Two checks, each with its own return value in r3, share the calling arm.
	.globl shared
	.type shared,@function
shared:
	cmpwi 4,0
	bne 1f
	mulli 3,3,3
	cmpwi 5,0
	bne 2f
	blr
1:	addi 3,3,7
	cmpwi 5,1
	bne 2f
	blr
2:	stwu 1,-16(1)
	mflr 0
	stw 0,20(1)
	bl quiet
	lwz 0,20(1)
	li 3,0
	addi 1,1,16
	mtlr 0
	blr
	.size shared,.-shared

	.hidden quiet
	.type quiet,@function
quiet:
	blr
	.size quiet,.-quiet

	.hidden relay
	.type relay,@function
relay:
	stwu 1,-16(1)
	mflr 0
	stw 0,20(1)
	bl quiet
	lwz 0,20(1)
	addi 1,1,16
	mtlr 0
	blr
	.size relay,.-relay

	.hidden take
	.type take,@function
take:
	addi 3,3,1
	blr
	.size take,.-take

	.hidden later
	.type later,@function
later:
	mr 3,4
	li 4,0
	blr
	.size later,.-later
