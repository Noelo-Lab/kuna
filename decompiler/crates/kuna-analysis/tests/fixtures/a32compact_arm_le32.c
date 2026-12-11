/* Fixture source for `a32compact_arm_le32`: GCC's A32 compact switch tables at -Os.

   `byte_dispatch` switches through `ldrb r0,[r3,r0]; add pc,pc,r0,lsl #2`, a
   table of byte offsets in .rodata that the code reaches through a literal-pool
   offset from the PC. `half_dispatch` doubles its index after the range check
   and reads halfword offsets (`ldrh`), because its cases lie more than 255
   words past the dispatch. Every case calls its own `mark_*` function.

       arm-linux-gcc -marm -march=armv7-a -Os -fpie -ffreestanding -nostdlib \
           -static -Wl,--build-id=none -o a32compact_arm_le32 a32compact_arm_le32.c

   (GCC 14.3, Buildroot 2021.11 toolchain.)

   SHA-256 817f59c8541bc6ad27a7af2c67c933890ecc128633f6b5cffe486a5a8b02aea3. */

#define MARK(n) __attribute__((noinline)) void mark_##n(void) { __asm__ volatile(""); }
MARK(0) MARK(1) MARK(2) MARK(5) MARK(9) MARK(13)
MARK(h1) MARK(h2) MARK(h4) MARK(h6)

__attribute__((noinline)) void pad(int n) { __asm__ volatile("" :: "r"(n)); }
#define P10 pad(0); pad(1); pad(2); pad(3); pad(4); pad(5); pad(6); pad(7); pad(8); pad(9);
#define FAR P10 P10 P10 P10 P10 P10 P10 P10 P10 P10 P10 P10 P10 P10 P10 P10 P10 P10 P10 P10 \
    P10 P10 P10 P10 P10 P10 P10 P10 P10 P10

__attribute__((noinline)) int byte_dispatch(int x) {
    switch (x) {
    case 0: mark_0(); return 10;
    case 1: mark_1(); return 11;
    case 2: mark_2(); return 12;
    case 5: mark_5(); return 15;
    case 9: mark_9(); return 19;
    case 13: mark_13(); return 23;
    default: return -1;
    }
}

__attribute__((noinline)) int half_dispatch(int x) {
    switch (x) {
    case 1: mark_h1(); FAR; return 11;
    case 2: mark_h2(); FAR; return 12;
    case 4: mark_h4(); FAR; return 14;
    case 6: mark_h6(); return 16;
    default: return -1;
    }
}

void _start(void) {
    volatile int x = 3;
    byte_dispatch(x);
    half_dispatch(x);
    for (;;) {
    }
}
