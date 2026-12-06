.text
.macro fn name
.globl \name
.type \name,@function
\name:
.endm
.macro guarded name, callee
fn \name
 push %rbp
 mov %rsp,%rbp
 test %edi,%edi
 je 1f
 mov $7,%eax
 pop %rbp
 ret
1:
 call \callee
.size \name,.-\name
.space 4
.endm
.macro returning name, callee
fn \name
 push %rbp
 mov %rsp,%rbp
 call \callee
 mov $9,%eax
 pop %rbp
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
 jmp 1f
 nop
1:
 mov $3,%eax
 ret
fn mystack_chk_fail_count
 ret
fn machine__exit
 ret
