# Uses of r2 the TOC rule does not follow: the function files nothing, nor
# does one it jumps into. Each case reads its own word of `slots`.
# Filed: away_and_back, after_padding, the first read of called_unreloaded
# and of runs_into_entry, the read behind the entry pair that follows it, and
# tail_through.
# Not filed: lands_reloading (its r2 and save slot come from
# stores_then_jumps), the second read of called_unreloaded, mid_pair
# (jumps_mid_pair lands on its second half), loops_mid_pair, slot_other,
# slot_part, through_frame_copy, indexed_store, moved_frame, moved_stack,
# conditional_jump, cold_stop.
#
#   powerpc64le-linux-gnu-as -mpower8 -o toc_scratch_ppc64le.o toc_scratch_ppc64le.s
#   powerpc64le-linux-gnu-ld -shared --build-id=none --no-toc-optimize -z max-page-size=0x1000 \
#       -o toc_scratch_ppc64le.so toc_scratch_ppc64le.o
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
	.macro enter
	mflr 0
	std 0,16(1)
	stdu 1,-32(1)
	.endm
	.macro leave
	addi 1,1,32
	ld 0,16(1)
	mtlr 0
	blr
	.endm
	.text

# The one use that is followed: r2 saved, another loaded for a call through
# a register, and the reload after it.
toc away_and_back
	enter
	std 2,24(1)
	ld 2,8(9)
	mtctr 12
	bctrl
	ld 2,24(1)
	ld 3,slots@toc(2)
	leave
endf away_and_back

# A scratch r2 is stored in the save slot and carried by a jump to code
# that reloads it.
toc stores_then_jumps
	mr 2,3
	std 2,24(1)
	b lands_reloading
endf stores_then_jumps

func between
	blr
endf between

local lands_reloading
	mtctr 12
	bctrl
	ld 2,24(1)
	ld 3,slots+8@toc(2)
	blr
endf lands_reloading

# After a call through a register r2 is the callee's until the reload. With
# none (a call into the vDSO) the rest of the run files nothing, and the
# function is not refused.
toc called_unreloaded
	enter
	ld 4,slots+88@toc(2)
	mtctr 12
	bctrl
	ld 3,slots+16@toc(2)
	leave
endf called_unreloaded

# Such a call that does not return, and the next function's entry behind it.
toc runs_into_entry
	ld 3,slots+96@toc(2)
	mtctr 12
	bctrl
local next_entry
	addis 2,12,.TOC.-next_entry@ha
	addi 2,2,.TOC.-next_entry@l
	.localentry next_entry,.-next_entry
	ld 3,slots+104@toc(2)
	blr
endf next_entry
endf runs_into_entry

func calls_next_entry
	enter
	bl next_entry
	leave
endf calls_next_entry

# r2 loaded for a jump through a register, as a tail call through a
# descriptor does.
toc tail_through
	ld 3,slots+112@toc(2)
	ld 2,8(9)
	mtctr 12
	bctr
endf tail_through

# A conditional jump through a register goes on with the loaded r2.
toc conditional_jump
	ld 2,8(9)
	mtctr 12
	cmpdi 4,0
	beqctr
	ld 3,slots+120@toc(2)
	blr
endf conditional_jump

# The second half of an entry pair is reached without the first.
func mid_pair
	addis 2,12,.TOC.-mid_pair@ha
.Lmid:
	addi 2,2,.TOC.-mid_pair@l
	ld 3,slots+24@toc(2)
	blr
endf mid_pair

func jumps_mid_pair
	li 2,0
	b .Lmid
endf jumps_mid_pair

func loops_mid_pair
	addis 2,12,.TOC.-loops_mid_pair@ha
1:	addi 2,2,.TOC.-loops_mid_pair@l
	ld 3,slots+32@toc(2)
	cmpdi 3,0
	bne 1b
	blr
endf loops_mid_pair

# The save slot is given another register, so the reload brings that back.
toc slot_other
	enter
	std 3,24(1)
	ld 2,8(9)
	mtctr 12
	bctrl
	ld 2,24(1)
	ld 3,slots+40@toc(2)
	leave
endf slot_other

# A word of the save slot is overwritten.
toc slot_part
	enter
	std 2,24(1)
	stw 3,28(1)
	mtctr 12
	bctrl
	ld 2,24(1)
	ld 3,slots+128@toc(2)
	leave
endf slot_part

# A store while r2 is away may be to the save slot, whatever it goes
# through: a copy of r1, an index, or r1 itself as it moves.
toc through_frame_copy
	enter
	mr 31,1
	mr 2,3
	std 2,24(31)
	mtctr 12
	bctrl
	ld 2,24(1)
	ld 3,slots+48@toc(2)
	leave
endf through_frame_copy

toc indexed_store
	enter
	mr 2,3
	li 10,24
	stdx 2,1,10
	mtctr 12
	bctrl
	ld 2,24(1)
	ld 3,slots+56@toc(2)
	leave
endf indexed_store

toc moved_frame
	mflr 0
	std 0,16(1)
	std 2,24(1)
	mr 2,3
	stdu 1,-64(1)
	mtctr 12
	bctrl
	ld 2,24(1)
	ld 3,slots+64@toc(2)
	addi 1,1,64
	ld 0,16(1)
	mtlr 0
	blr
endf moved_frame

# r1 moves without a store while r2 is away.
toc moved_stack
	mflr 0
	std 0,16(1)
	std 2,24(1)
	mr 2,3
	addi 1,1,-64
	mtctr 12
	bctrl
	ld 2,24(1)
	ld 3,slots+136@toc(2)
	addi 1,1,64
	ld 0,16(1)
	mtlr 0
	blr
endf moved_stack

# A refusal ends with the function it reaches: the words after cold_stop
# are not code, and after_padding is another function, reached with a good r2.
toc hot_stop
	mr 2,3
	b cold_stop
endf hot_stop

func between_stop
	blr
endf between_stop

local cold_stop
	enter
	ld 3,slots+72@toc(2)
	bl helper
	.long 0
endf cold_stop

local after_padding
	ld 3,slots+80@toc(2)
	blr
endf after_padding

toc warm
	cmpdi 3,0
	beq after_padding
	cmpdi 4,0
	beq lands_reloading
	b cold_stop
endf warm

	.type helper,@function
helper:
	blr
	.size helper,.-helper

	.data
	.globl slots
	.type slots,@object
slots:	.quad 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18
	.size slots,.-slots
