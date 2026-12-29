/* riscv64-linux-gnu-gcc -O2 -fPIC -shared -nostdlib -ffreestanding -Wl,--build-id=none -s -o pltstub_buf_riscv64.so pltstub_buf_riscv64.c
 *
 * `buf_init` returns a 16-byte structure in a0:a1. Its own body leaves a0 as it
 * came in, so only its callers, which read the pair after a call through its
 * PLT stub, say that it returns one. */
typedef struct { char *base; unsigned long len; } buf;

__attribute__((noinline, noipa)) buf buf_init(char *base, unsigned len) {
    buf b;
    b.base = base;
    b.len = len;
    return b;
}

__attribute__((noinline, noipa)) int put(buf *out, char *p, unsigned n) {
    *out = buf_init(p, n);
    return 0;
}

__attribute__((noinline, noipa)) unsigned long both(char *p, unsigned n) {
    buf b = buf_init(p + 1, n + 1);
    return (unsigned long)b.base ^ b.len;
}
