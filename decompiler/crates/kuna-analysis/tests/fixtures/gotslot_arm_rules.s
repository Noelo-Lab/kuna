@ Where the ARM PC-relative slot load must and must not be believed.
@ clang-21 --target=armv7-linux-gnueabihf -c gotslot_arm_rules.s -o gotslot_arm_rules.o
@ ld.lld-21 -shared --build-id=none gotslot_arm_rules.o -o gotslot_arm_rules.so
	.syntax unified
	.arm
	.data
	.balign 4
slots:
	.long 0, 0
	.text
	.balign 4

@ The pair, to a word outside the GOT.
	.globl direct
	.type direct,%function
direct:
	ldr r0, .Ld
.Ld_pc:
	ldr r0, [pc, r0]
	bx lr
.Ld:
	.long slots-(.Ld_pc+8)
	.size direct,.-direct

@ The register is written between the pool load and the PC-relative load.
	.globl overwritten
	.type overwritten,%function
overwritten:
	ldr r0, .Lo
	mov r0, #8
.Lo_pc:
	ldr r0, [pc, r0]
	bx lr
	nop
.Lo:
	.long slots-(.Lo_pc+8)
	.size overwritten,.-overwritten

@ Two paths hand the load different words.
	.globl joined
	.type joined,%function
joined:
	cmp r0, #0
	beq 1f
	ldr r1, .Lj
	b 2f
1:	ldr r1, .Lj+4
2:
.Lj_pc:
	ldr r0, [pc, r1]
	bx lr
.Lj:
	.long slots-(.Lj_pc+8)
	.long slots+4-(.Lj_pc+8)
	.size joined,.-joined
