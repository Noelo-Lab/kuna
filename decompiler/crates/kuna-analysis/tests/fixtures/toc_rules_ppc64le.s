# Where r2 is believed to hold the TOC base, and where a high half taken
# from it is still in its register. Each case reads its own word of `slots`
# or of `far`, which is too far from the TOC base for one displacement.
# Filed: plain, kept (both loads), reloaded, past_branch, past_return (both
# accesses), self_copy, barrier, zero_high, copied, zero_low and far_add (the address
# 0x20000 past the TOC base), two_high, updated (one read).
# Not filed: wrong_entry, scratch, left_foreign (either read), unreloaded,
# wrong_slot, entered_foreign (either read), clobbered, joined, looped,
# across_call, copied_half, the load after trapped, cold_half, cold_next,
# cold_li, saved_foreign, cold_saved, fallen, after_foreign (jumped into
# from a function that is refused).
#
#   powerpc64le-linux-gnu-as -mpower8 -o toc_rules_ppc64le.o toc_rules_ppc64le.s
#   powerpc64le-linux-gnu-ld -shared --build-id=none --no-toc-optimize -z max-page-size=0x1000 \
#       -o toc_rules_ppc64le.so toc_rules_ppc64le.o
	.abiversion 2
	.macro func name
	.globl \name
	.type \name,@function
\name:
	.endm
# A function that opens with the entry pair computing the TOC base.
	.macro toc name
	func \name
	addis 2,12,.TOC.-\name@ha
	addi 2,2,.TOC.-\name@l
	.localentry \name,.-\name
	.endm
	.macro local name
	.type \name,@function
\name:
	.endm
	.macro endf name
	.size \name,.-\name
	.endm
	.text

# The global entry computes the TOC base: the read is filed.
toc plain
	ld 3,slots@toc(2)
	blr
endf plain

# An entry pair that computes something else.
func wrong_entry
	addis 2,12,0x10
	addi 2,2,0x10
	ld 3,slots+8@toc(2)
	blr
endf wrong_entry

# r2 used as a scratch register.
toc scratch
	li 2,0
	ld 3,slots+16@toc(2)
	blr
endf scratch

# A foreign r2 leaves by a jump: where it holds cannot be told, and the
# read before it is not filed either.
toc left_foreign
	ld 3,slots+24@toc(2)
	ld 2,8(9)
	b 1f
	nop
1:	ld 4,slots+32@toc(2)
	blr
endf left_foreign

# The caller's r2 comes back from its save slot after the call.
toc reloaded
	mflr 0
	std 0,16(1)
	stdu 1,-32(1)
	std 2,24(1)
	mtctr 12
	ld 2,8(9)
	bctrl
	ld 2,24(1)
	ld 3,slots+40@toc(2)
	addi 1,1,32
	ld 0,16(1)
	mtlr 0
	blr
endf reloaded

# No reload after the call: r2 is still the callee's.
toc unreloaded
	mflr 0
	std 0,16(1)
	stdu 1,-32(1)
	mtctr 12
	ld 2,8(9)
	bctrl
	ld 3,slots+48@toc(2)
	addi 1,1,32
	ld 0,16(1)
	mtlr 0
	blr
endf unreloaded

# The ELFv1 save slot is an ordinary stack word under ELFv2.
toc wrong_slot
	ld 2,40(1)
	ld 3,slots+56@toc(2)
	blr
endf wrong_slot

# A branch lands between the foreign write and the reload.
toc entered_foreign
	ld 3,slots+64@toc(2)
	cmpdi 4,0
	beq 1f
	ld 2,8(9)
1:	mtctr 12
	bctrl
	ld 2,24(1)
	ld 4,slots+72@toc(2)
	blr
endf entered_foreign

# `or 2,2,2` is a priority hint, not a write of r2.
toc self_copy
	or 2,2,2
	ld 3,slots+80@toc(2)
	blr
endf self_copy

# `ori 2,2,0` is a speculation barrier, not a write of r2 either.
toc barrier
	ori 2,2,0
	ld 3,slots+128@toc(2)
	blr
endf barrier

# A high half and the two loads through it.
toc kept
	addis 9,2,far@toc@ha
	lwz 3,far@toc@l(9)
	lwz 4,far+4@toc@l(9)
	blr
endf kept

# The register is written between the half and the load.
toc clobbered
	addis 9,2,far+8@toc@ha
	li 9,0
	lwz 3,far+8@toc@l(9)
	blr
endf clobbered

# A second path reaches the load with something else in the register.
toc joined
	addis 9,2,far+16@toc@ha
	cmpdi 3,0
	bne 1f
	mr 9,4
1:	lwz 3,far+16@toc@l(9)
	blr
endf joined

# The half reaches the loop head by falling into it, and the loop comes
# back with the register advanced.
toc looped
	addis 9,2,far+32@toc@ha
1:	lwz 3,far+32@toc@l(9)
	addi 9,9,4
	cmpdi 3,0
	bne 1b
	blr
endf looped

# A conditional branch leaves the half on its fall-through.
toc past_branch
	addis 9,2,far+40@toc@ha
	cmpdi 3,0
	beq 1f
	lwz 3,far+40@toc@l(9)
1:	blr
endf past_branch

# A conditional return leaves it too.
toc past_return
	addis 9,2,far+8@toc@ha
	lwz 10,far+8@toc@l(9)
	cmpwi 10,0
	beqlr
	stw 10,far+12@toc@l(9)
	blr
endf past_return

# A high half of zero, which the linker was told not to remove.
toc zero_high
	addis 9,2,0
	ld 3,slots+88@toc@l(9)
	blr
endf zero_high

# A copy of r2 is the base in another register.
toc copied
	mr 9,2
	ld 3,slots+96@toc(9)
	blr
endf copied

# The low part is zero: the address is complete, and still in r3.
toc zero_low
	addis 3,2,2
	addi 3,3,0
	blr
endf zero_low

# The same with the address left in another register.
toc far_add
	addis 9,2,2
	addi 3,9,0
	blr
endf far_add

# A copy of a half is not an address.
toc copied_half
	addis 3,2,2
	or 3,3,3
	blr
endf copied_half

# A second high part through the first, then the load.
toc two_high
	addis 9,2,1
	addis 9,9,1
	lwz 3,8(9)
	blr
endf two_high

# The walk runs past the trap into code that has no symbol and is called
# from elsewhere: r9 there is the caller's, not the half.
toc trapped
	addis 9,2,far+52@toc@ha
	trap
.Lafter_trap:
	lwz 3,far+52@toc@l(9)
	blr
endf trapped

func calls_after_trap
	mflr 0
	std 0,16(1)
	stdu 1,-32(1)
	bl .Lafter_trap
	addi 1,1,32
	ld 0,16(1)
	mtlr 0
	blr
endf calls_after_trap

# r2 is a scratch register here, and the function goes on in two other
# bodies: it is foreign there too. They are local, so the branches are direct.
toc hot
	mr 2,3
	cmpdi 4,0
	beq cold_half
	blr
endf hot

local cold_half
	ld 3,slots+104@toc(2)
	cmpdi 3,0
	beq cold_next
	blr
endf cold_half

local cold_next
	ld 3,slots+112@toc(2)
	blr
endf cold_next

# A function with the base in r2 goes on in each of the bodies a foreign r2
# also reaches, so only the foreign one keeps their reads from being filed.
toc warm
	cmpdi 3,0
	beq cold_half
	cmpdi 4,0
	beq cold_li
	cmpdi 5,0
	beq cold_saved
	b fallen
endf warm

# `hot` with a constant in r2.
toc hot_li
	li 2,0
	cmpdi 4,0
	beq cold_li
	blr
endf hot_li

local cold_li
	ld 3,slots+136@toc(2)
	blr
endf cold_li

# The scratch r2 is stored in the save slot before the call, so the reload
# brings it back, not the base.
toc saved_foreign
	mflr 0
	std 0,16(1)
	stdu 1,-32(1)
	mr 2,3
	std 2,24(1)
	bl helper
	ld 2,24(1)
	ld 3,slots+144@toc(2)
	addi 1,1,32
	ld 0,16(1)
	mtlr 0
	blr
endf saved_foreign

# The same in the body a jump with a foreign r2 lands on.
toc hot_saved
	mr 2,3
	b cold_saved
endf hot_saved

func between
	blr
endf between

local cold_saved
	mflr 0
	std 0,16(1)
	stdu 1,-32(1)
	std 2,24(1)
	bl helper
	ld 2,24(1)
	ld 3,slots+160@toc(2)
	addi 1,1,32
	ld 0,16(1)
	mtlr 0
	blr
endf cold_saved

# The function ends by running into the next with a foreign r2.
toc falls_out
	cmpdi 4,0
	mr 2,3
endf falls_out

local fallen
	ld 3,slots+152@toc(2)
	blr
endf fallen

# A jump with a foreign r2 to a global entry, which computes the base anew.
# The label keeps the branch off the local entry.
func jumps_foreign
	li 2,0
	b .Lglobal_entry
endf jumps_foreign

.Lglobal_entry:
local after_foreign
	addis 2,12,.TOC.-after_foreign@ha
	addi 2,2,.TOC.-after_foreign@l
	.localentry after_foreign,.-after_foreign
	ld 3,slots+120@toc(2)
	blr
endf after_foreign

# An update-form load is one read, not also the address it leaves.
toc updated
	addis 9,2,far+48@toc@ha
	lwzu 10,far+48@toc@l(9)
	blr
endf updated

# r9 does not survive the call.
toc across_call
	mflr 0
	std 0,16(1)
	stdu 1,-32(1)
	addis 9,2,far+24@toc@ha
	bl helper
	lwz 3,far+24@toc@l(9)
	addi 1,1,32
	ld 0,16(1)
	mtlr 0
	blr
endf across_call

	.type helper,@function
helper:
	blr
	.size helper,.-helper

	.data
	.globl slots
	.type slots,@object
slots:	.quad 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21
	.size slots,.-slots
	.bss
	.space 0x20000
	.globl far
	.type far,@object
far:	.space 56
	.size far,.-far
	.space 0x10000
