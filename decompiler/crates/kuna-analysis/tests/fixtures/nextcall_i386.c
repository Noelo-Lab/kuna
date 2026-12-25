/* Fixture source for `nextcall_i386`: a stripped static i386 executable without
   `.eh_frame`. `die_oom` is one call to `fatal`, the function right after it. A
   `call` to the next instruction reads the program counter only when the code
   there takes the return address, so `die_oom` is a thunk to `fatal`.

   Built with Ubuntu clang 14.0.0 and GNU ld and strip 2.38:

       clang -m32 -Os -mstack-alignment=4 -static -nostdlib -fno-pic \
           -fno-asynchronous-unwind-tables \
           -Wl,--build-id=none,-z,max-page-size=0x1000,-z,noseparate-code \
           nextcall_i386.c -o nextcall_i386
       strip -R .comment nextcall_i386 */
#define NI __attribute__((noinline))
volatile int code, log_[4];
void die_oom(void) __attribute__((noreturn));
NI __attribute__((noreturn)) static void fatal(void);
NI __attribute__((noreturn)) void die_oom(void) { fatal(); }
NI __attribute__((noreturn)) static void fatal(void) { log_[0] = code; log_[1] = 7; for (;;) __asm__ volatile("int $0x80" :: "a"(1), "b"(12)); }
NI int check(int a) { if (a > 100) die_oom(); return a * 3; }
NI int check2(int a) { if (a < -100) die_oom(); return a * 5; }
void _start(void) { code = check(code) + check2(code); for (;;) __asm__ volatile("int $0x80" :: "a"(1), "b"(0)); }
