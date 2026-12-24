/* PowerPC64 ELFv2 functions that end without a branch, each in front of a cold
 * part of a function that has no TOC pointer. `ends_in_trap` ends in a trap and
 * `ends_in_call` in a call through a pointer that does not return. Under
 * -DPOWER10 r2 is an ordinary register: HOT keeps a pointer from its argument in
 * it, and its cold part reads through that. Build commands are in the fixtures
 * README. */
#if defined(POWER10)
struct far { char pad[0x12340]; int *p; };
__attribute__((cold, noinline, noclone, noreturn, section(".text.stop"))) static void stop(int a, int b, int c) {
    for (;;) __asm__ volatile("nop" ::"r"(a), "r"(b), "r"(c));
}
int HOT(struct far *t, int n, int m, int *out) {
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
#elif defined(TRAP)
static volatile int trapped;
__attribute__((cold)) void ends_in_trap(int a) {
    trapped = a;
    __builtin_trap();
}
#else
typedef void __attribute__((noreturn)) (*handler)(int);
static volatile int called;
__attribute__((cold)) void ends_in_call(const handler *die, int a) {
    called = a;
    die[1](called);
}
char far_bytes[0x20000];
#endif
