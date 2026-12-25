/* clang --target=aarch64-linux-gnu 14 -O2 -ffreestanding -fno-stack-protector -static -nostdlib -fuse-ld=lld -s. digits()
 * never reads its first parameter, so clang leaves x0 as the call of width() left it. */
#define NI __attribute__((noinline))
volatile long sink;
NI long width(long v) { sink = v; return v >> 3; }
NI long digits(void *ctx, char *buf, long v) {
    long n = 0;
    do { buf[n++] = '0' + v % 10; v /= 10; } while (v);
    return n;
}
NI long show(void *ctx, char *buf, long v) {
    sink = width(v);
    return digits(ctx, buf + 1, v) + 1;
}
void _start(void) { char b[32]; sink = show(0, b, sink); for (;;) ; }
