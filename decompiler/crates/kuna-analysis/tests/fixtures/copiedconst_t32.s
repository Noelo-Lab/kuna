// Thumb-2 twins of copiedconst_a64.s: ext4(p, 64, 0, 64) as GCC -O2 writes it,
// ext2(c ? *p : 64, 7) after tail duplication, and ext2(0x12345, 0x12345) staged
// through scratch registers from the literal pool, as GCC -O0 writes it,
// accept(fd, NULL, NULL) as GCC -O0 writes it for glibc's transparent union, and
// in ARM state the instructions GCC -O2 gives ioctl(0, TIOCSCTTY, 0), whose result
// the caller does not use.
 .syntax unified
 .arch armv7-a
 .thumb
 .text
 .macro FN n
 .p2align 2
 .globl \n
 .type \n,%function
 .thumb_func
\n:
 .endm

FN twice
 push {r4,lr}
 movs r3,#64
 movs r2,#0
 mov r1,r3
 bl ext4
 pop {r4,pc}

FN merged
 push {r4,lr}
 cbz r1,1f
 ldr r2,[r0]
 mov r0,r2
 movs r1,#7
 bl ext2
 pop {r4,pc}
1: movs r2,#64
 mov r0,r2
 movs r1,#7
 bl ext2
 pop {r4,pc}

FN pooled
 push {r4,lr}
 ldr r2,=0x12345
 ldr r3,=0x12345
 mov r1,r2
 mov r0,r3
 bl ext2
 pop {r4,pc}
 .ltorg

FN optnull                  // GCC -O0: *p = 1; return accept(fd, NULL, NULL);
 push {r7,lr}
 sub sp,#8
 add r7,sp,#0
 str r0,[r7,#4]
 str r1,[r7,#0]
 ldr r3,[r7,#4]
 movs r2,#1
 str r2,[r3,#0]
 movs r3,#0
 movs r2,#0
 mov r1,r3
 ldr r0,[r7,#0]
 bl ext3
 mov r3,r0
 mov r0,r3
 adds r7,#8
 mov sp,r7
 pop {r7,pc}

 .arm
 .p2align 2
 .globl sctty
 .type sctty,%function
sctty:                      // ARM: GCC -O2's ioctl(0, TIOCSCTTY, 0), its result unused
 push {r4,lr}
 mov r4,r0
 mov r2,#0
 movw r1,#21518
 mov r0,r2
 bl ioctl
 mov r0,r4
 pop {r4,pc}
