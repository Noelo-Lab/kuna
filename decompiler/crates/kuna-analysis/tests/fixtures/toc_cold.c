/* PowerPC64 ELFv2 code of both kinds in one image, none of it pc-relative.
 * Under -DPOWER10 no function touches a global, but GCC still allocates r2 like
 * any other register: `hot_field` and `hot_word` keep a pointer from their
 * argument in it, and the cold parts split from them read through that r2.
 * Without it r2 is the TOC pointer. `fatal` ends in a call that does not return
 * and runs on into the first of those cold parts, and `checked` has a cold part
 * of its own. Build commands are in the fixtures README. */
#ifdef POWER10
struct far { char pad[0x12340]; int *p; };
struct near { int *p; int k; };
__attribute__((cold, noinline, noclone, noreturn, section(".text.stop"))) static void stop(int a, int b, int c) {
    for (;;) __asm__ volatile("nop" ::"r"(a), "r"(b), "r"(c));
}
int hot_field(struct far *t, int n, int m, int *out) {
    int *r = t->p;
    int sum = r[0] + m;
    if (n < 0) {
        *out = r[7];
        stop(r[3], r[5], r[6]);
    }
    out[1] = r[1];
    out[2] = r[2];
    return sum + r[1];
}
int hot_word(struct near *t, int n, int m, int *out) {
    int k = t->k + 0x12345678;
    int *r = t->p;
    int sum = r[0] + m + k;
    if (n < 0) {
        *out = r[7];
        stop(r[3], r[5], r[6]);
    }
    out[1] = r[1];
    out[2] = r[2];
    return sum + r[1];
}
#else
extern void die(int) __attribute__((noreturn));
static volatile int failures, checks;
char far_bytes[0x20000];
__attribute__((cold, noinline, noclone, noreturn, section(".text.stop"))) static void halt(int a) {
    for (;;) __asm__ volatile("nop" ::"r"(a));
}
int checked(int n) {
    if (n < 0) {
        failures = n;
        halt(checks);
    }
    return ++checks;
}
__attribute__((cold, noinline)) void fatal(int code) {
    failures = code;
    die(failures);
}
#endif
