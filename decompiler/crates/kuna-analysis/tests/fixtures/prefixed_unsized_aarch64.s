.text
.macro fn name
.globl \name
.type \name,%function
\name:
.endm
.macro guarded name, callee
fn \name
 stp x29,x30,[sp,#-16]!
 mov x29,sp
 cbz w0,1f
 mov w0,#7
 ldp x29,x30,[sp],#16
 ret
1:
 bl \callee
.size \name,.-\name
.space 4
.endm
.macro returning name, callee
fn \name
 stp x29,x30,[sp,#-16]!
 mov x29,sp
 bl \callee
 mov w0,#9
 ldp x29,x30,[sp],#16
 ret
.size \name,.-\name
.endm
guarded probe, stub___stack_chk_fail
guarded hops, hop___assert_fail
guarded counts, mystack_chk_fail_count
guarded leaves, machine__exit
returning keeps_mid, stub___stack_chk_fail
fn stub___stack_chk_fail
 ret
fn hop___assert_fail
 b 1f
 nop
1:
 mov w0,#3
 ret
fn mystack_chk_fail_count
 ret
fn machine__exit
 ret
