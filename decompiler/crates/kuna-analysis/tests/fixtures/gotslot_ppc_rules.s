# Where a PPC32 GOT pointer derived from `bcl 20,31,$+4` is and is not believed.
# Each case reads its own word of `slots`, so the readers of a word say which
# accesses were filed.
# powerpc-linux-gnu-gcc -c gotslot_ppc_rules.s -o gotslot_ppc_rules.o
# powerpc-linux-gnu-ld -shared --build-id=none -z max-page-size=0x1000 gotslot_ppc_rules.o -o gotslot_ppc_rules.so
	.macro base reg
	bcl 20,31,1f
1:	mflr \reg
	addis \reg,\reg,(slots+32768-1b)@ha
	addi \reg,\reg,(slots+32768-1b)@l
	.endm
	.macro slot rt, n, reg
	lwz \rt,(4*\n-32768)(\reg)
	.endm

	.section .got2,"aw"
	.balign 4
slots:
	.fill 24,4,0
	.text
	.balign 4

# Word 0: no idiom, so r30 is whatever the caller left.
	.globl unproven
	.hidden unproven
	.type unproven,@function
unproven:
	slot 9,0,30
	blr
	.size unproven,.-unproven

# Word 1: one path skips the idiom, so nothing holds at the join.
	.globl late
	.type late,@function
late:
	cmpwi 3,0
	beq 2f
	base 30
2:	slot 9,1,30
	blr
	.size late,.-late

# Word 2 is read; word 3 is not, the register having been written.
	.globl rewritten
	.type rewritten,@function
rewritten:
	mflr 0
	base 30
	mtlr 0
	slot 9,2,30
	mr 30,4
	slot 10,3,30
	blr
	.size rewritten,.-rewritten

# Words 4 and 5 are not read: the base is in r9, which calls do not preserve,
# and a base is followed only in a register they do.
	.globl scratch
	.type scratch,@function
scratch:
	stwu 1,-16(1)
	mflr 0
	stw 0,20(1)
	base 9
	slot 10,4,9
	bl unproven
	slot 10,5,9
	lwz 0,20(1)
	mtlr 0
	addi 1,1,16
	blr
	.size scratch,.-scratch

# Word 6 is written.
	.globl stores
	.type stores,@function
stores:
	mflr 0
	base 30
	mtlr 0
	stw 3,(4*6-32768)(30)
	blr
	.size stores,.-stores

# Word 7: the early exit comes before the prologue, as shrink-wrapping puts it.
	.globl shrunk
	.type shrunk,@function
shrunk:
	cmpwi 3,0
	beq 9f
	mflr 0
	base 30
	mtlr 0
	slot 3,7,30
9:	blr
	.size shrunk,.-shrunk

# Words 8 and 9: each return path restores r30 for itself.
	.globl two_exits
	.type two_exits,@function
two_exits:
	stwu 1,-16(1)
	mflr 0
	stw 30,8(1)
	base 30
	mtlr 0
	cmpwi 3,0
	beq 2f
	slot 3,8,30
	lwz 30,8(1)
	addi 1,1,16
	blr
2:	slot 3,9,30
	lwz 30,8(1)
	addi 1,1,16
	blr
	.size two_exits,.-two_exits

# Word 10: the idiom is in code the function only jumps to.
	.globl tailed
	.type tailed,@function
tailed:
	addi 3,3,1
	b .Ltail
	.size tailed,.-tailed
	nop
.Ltail:
	mflr 0
	base 30
	mtlr 0
	slot 3,10,30
	blr

# Words 11 and 12: the second load overwrites the register it reads through.
	.globl resolver
	.type resolver,@function
resolver:
	mflr 0
	base 30
	mtlr 0
	slot 0,11,30
	slot 30,12,30
	mtctr 0
	bctr
	.size resolver,.-resolver

# Word 14 is read. The call does not return, and what follows it is another
# function, called from `enters`. One of its paths derives r30 and the other
# does not, so word 13 is not read, although the value `dies` left agrees.
	.globl dies
	.type dies,@function
dies:
	stwu 1,-16(1)
	mflr 0
	stw 0,20(1)
	base 30
	slot 9,14,30
	bl unproven
	.size dies,.-dies
.Lnext:
	cmpwi 3,0
	beq 3f
	base 30
	b 4f
3:	nop
4:	slot 11,13,30
	mtctr 11
	bctr

	.globl enters
	.type enters,@function
enters:
	mflr 0
	stwu 1,-16(1)
	stw 0,20(1)
	bl .Lnext
	lwz 0,20(1)
	addi 1,1,16
	mtlr 0
	blr
	.size enters,.-enters

# Words 15 and 16 are not read. The cold part has its own symbol, so it starts
# with nothing, and its jump back brings nothing to the parent's tail.
	.type warm.cold,@function
warm.cold:
	slot 4,15,30
	b .Lwarm
	.size warm.cold,.-warm.cold

	.globl warm
	.type warm,@function
warm:
	mflr 0
	base 30
	mtlr 0
	cmpwi 3,0
	beq warm.cold
	li 4,0
.Lwarm:
	slot 3,16,30
	add 3,3,4
	blr
	.size warm,.-warm

# Word 18 is read; word 17 is not. `leaves` ends in a call that does not
# return, and what follows has no symbol and no caller: nothing says it runs
# with the register `leaves` left.
	.globl leaves
	.type leaves,@function
leaves:
	stwu 1,-16(1)
	mflr 0
	stw 0,20(1)
	base 30
	slot 9,18,30
	bl unproven
	.size leaves,.-leaves
	slot 11,17,30
	mtctr 11
	bctr

# Word 20 is read; word 19 is not. No symbol sizes `halts`, which ends in a
# trap: nothing says where it ends or that what follows the trap ever runs.
	.globl halts
	.type halts,@function
halts:
	mflr 0
	base 30
	mtlr 0
	slot 9,20,30
	trap
	slot 11,19,30
	mtctr 11
	bctr

# Word 21 is read through a copy of the base made with `mr`.
	.globl copies
	.type copies,@function
copies:
	mflr 0
	base 30
	mtlr 0
	mr 29,30
	slot 9,21,29
	blr
	.size copies,.-copies

# Word 23 is read; word 22 is not. No symbol sizes `forks`, so nothing says
# the code on either side of its conditional branch belongs to it.
	.globl forks
	.type forks,@function
forks:
	mflr 0
	base 30
	mtlr 0
	slot 9,23,30
	cmpwi 3,0
	beq 1f
	slot 9,22,30
1:	blr
