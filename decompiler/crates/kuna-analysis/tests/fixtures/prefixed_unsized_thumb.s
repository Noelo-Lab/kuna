.syntax unified
.arch armv7-a
.text
.thumb
.globl probe
.type probe,%function
.thumb_func
probe:
 push {r4,lr}
 cmp r0,#0
 beq 1f
 movs r0,#7
 pop {r4,pc}
1:
 bl tstub___stack_chk_fail
.size probe,.-probe
.space 4
.arm
.globl wide
.type wide,%function
wide:
 push {r4,lr}
 cmp r0,#0
 beq 1f
 mov r0,#7
 pop {r4,pc}
1:
 blx wide___stack_chk_fail
.size wide,.-wide
.space 4
.thumb
.globl tstub___stack_chk_fail
.type tstub___stack_chk_fail,%function
.thumb_func
tstub___stack_chk_fail:
 mov pc,lr
 nop
.globl wide___stack_chk_fail
.type wide___stack_chk_fail,%function
.thumb_func
wide___stack_chk_fail:
 mov pc,lr
 nop
 nop
 nop
.size wide___stack_chk_fail,.-wide___stack_chk_fail
