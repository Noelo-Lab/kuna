/* formatstring: a long double vararg on Android x86-64.
 *
 * Android's x86-64 long double is an IEEE binary128 and travels in an XMM
 * register, named or variadic, never in a stack slot: ratio, mid and last
 * leave theirs in xmm0 (mid's int after it in a general register), and
 * ratio0 is the same call without optimization. plain prints a double and an
 * int with no L, which every x86-64 image types alike. The top-level asm is
 * the NDK's .note.android.ident note (API 21), which marks the image Android.
 *
 * clang-14 --target=x86_64-linux-android21 -O2 -fPIC -fno-stack-protector \
 *     -c fmtld_android_x86_64.c -o f.o
 * ld -shared --build-id=none -o fmtld_android_x86_64.so f.o
 * (Ubuntu clang 14.0.0, GNU ld 2.38; no NDK needed)
 */
int printf(const char *, ...);
int snprintf(char *, unsigned long, const char *, ...);
#define NI __attribute__((noinline))

__asm__(".section .note.android.ident,\"a\",@note\n"
        ".balign 4\n"
        ".long 8, 132, 1\n"
        ".asciz \"Android\"\n"
        ".long 21\n"
        ".fill 128,1,0\n"
        ".text\n");

NI int ratio(int a, int b) { return printf("ratio %Lf %d\n", (long double)a / 3, b); }

NI int mid(int a, int b, int c) {
    long double q = (long double)a * b;
    return printf("mid %d %Lf %d\n", a, q, c);
}

NI int last(char *buf, long double x, int a) { return snprintf(buf, 64, "last %.1Lf %d", x + 1, a); }

NI __attribute__((optnone)) int ratio0(int a, int b) { return printf("ratio0 %Lf %d\n", (long double)a / 3, b); }

NI int plain(int a, double d) { return printf("plain %d %f\n", a, d); }

int main(int argc, char **argv) {
    char buf[64];
    (void)argv;
    return ratio(argc, 2) + mid(argc, 3, 4) + last(buf, argc, argc) + ratio0(argc, 5) + plain(argc, argc);
}
