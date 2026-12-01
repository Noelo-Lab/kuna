// Calls to undeclared imports that pass one constant in two argument registers,
// and the scratch-register shapes that look the same. ext1..ext5 take 1..5 arguments.
 .text
 .macro FN n
 .p2align 4
 .globl \n
 .type \n,%function
\n:
 .endm
 .macro ENTER
 stp x29,x30,[sp,#-32]!
 mov x29,sp
 str x19,[sp,#16]
 mov x19,x0
 .endm
 .macro LEAVE
 ldr x19,[sp,#16]
 ldp x29,x30,[sp],#32
 ret
 .endm

FN twice                    // ext4(p, 64, 0, 64), GCC -O2
 ENTER
 mov x3,#64
 mov w2,#0
 mov x1,x3
 bl ext4
 LEAVE

FN twice_word               // ext3(p, 17, 17) with 32-bit registers
 ENTER
 mov w2,#17
 mov w1,w2
 bl ext3
 LEAVE

FN merged                   // ext2(c ? *p : 64, 7) after tail duplication
 ENTER
 cbz x1,1f
 ldr x2,[x0]
 mov x0,x2
 mov x1,#7
 bl ext2
 LEAVE
1: mov x2,#64
 mov x0,x2
 mov x1,#7
 bl ext2
 LEAVE

FN kept                     // 64 held across a call to a local function for ext3(p, 64, 64)
 ENTER
 mov x2,#64
 mov x1,x2
 bl local1
 mov x0,x19
 bl ext3
 LEAVE

FN swap                     // ext2(b, a)
 ENTER
 mov x2,x0
 mov x0,x1
 mov x1,x2
 bl ext2
 LEAVE

FN staged                   // ext1(*p), staged through x3
 ENTER
 ldr x3,[x0]
 mov x0,x3
 bl ext1
 LEAVE

FN hole                     // ext1(5): nothing sets x1 or x2
 ENTER
 mov x3,#5
 mov x0,x3
 bl ext1
 LEAVE

FN stored                   // ext3(p, 64, 0) with 64 also stored
 ENTER
 mov x3,#64
 mov w2,#0
 mov x1,x3
 str x3,[x19,#8]
 bl ext3
 LEAVE

FN built                    // ext2(p, &table), the address built in x2 and copied down
 ENTER
 adrp x2,table
 add x2,x2,:lo12:table
 mov x1,x2
 bl ext2
 LEAVE

FN ordered                  // ext2(b, 1): 1 waits in x2 while x1 moves into x0
 ENTER
 mov x2,#1
 mov x0,x1
 mov x1,x2
 bl ext2
 LEAVE

FN lowered                  // switch (a) { case 1: ext2(g, p); case 2: ext5(a, q, b - 3, 64, 64);
 sub sp,sp,#64              // default: ext5(b, q->l, a - 3, b, a - 3); }, Clang -O0
 stp x29,x30,[sp,#48]
 add x29,sp,#48
 stur w0,[x29,#-4]
 sturh w1,[x29,#-6]
 stur w2,[x29,#-12]
 str x3,[sp,#24]
 ldur w8,[x29,#-12]
 subs w8,w8,#9
 str w8,[sp,#20]
 ldur w8,[x29,#-4]
 str w8,[sp,#12]
 subs w8,w8,#1
 b.eq 2f
 b 1f
1: ldr w8,[sp,#12]
 subs w8,w8,#2
 b.eq 3f
 b 4f
2: adrp x8,:got:g
 ldr x8,[x8,:got_lo12:g]
 ldr w0,[x8]
 ldur w1,[x29,#-12]
 bl ext2
 str w0,[sp,#16]
 b 5f
3: ldur w0,[x29,#-4]
 ldr x1,[sp,#24]
 ldursh w8,[x29,#-6]
 subs w2,w8,#3
 mov w4,#64
 mov w3,w4
 bl ext5
 str w0,[sp,#16]
 b 5f
4: ldursh w0,[x29,#-6]
 ldr x8,[sp,#24]
 ldr x1,[x8,#8]
 ldur w8,[x29,#-4]
 subs w2,w8,#3
 ldursh w3,[x29,#-6]
 ldur w8,[x29,#-4]
 subs w4,w8,#3
 bl ext5
 str w0,[sp,#16]
 b 5f
5: ldr w8,[sp,#16]
 ldr w9,[sp,#20]
 add w0,w8,w9
 ldp x29,x30,[sp,#48]
 add sp,sp,#64
 ret

FN narrow                   // ext3(p, 0, 5) with 1 << 32 left in x3: w1 gets its low half
 ENTER
 mov x3,#0x100000000
 mov w2,#5
 mov w1,w3
 bl ext3
 LEAVE

FN widths                   // if (e == -3) return ext4(p, 5, (unsigned)e, (unsigned long)e);
 cmn w3,#3                  // return 0;, GCC 7.5 -O1 with e the fourth parameter
 b.eq 1f
 mov w0,#0
 ret
1: stp x29,x30,[sp,#-16]!
 add x29,sp,#0
 mov x3,#-3
 mov w2,w3
 mov w1,#5
 bl ext4
 ldp x29,x30,[sp],#16
 ret

FN local1                   // a system call that leaves x1 to x3 alone
 .hidden local1
 mov x8,#93
 svc #0
 ret

 .data
 .p2align 3
table:
 .quad 0
 .globl g
g:
 .word 0
