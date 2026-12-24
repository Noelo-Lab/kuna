/* An AArch64 caller points x8 at a stack buffer and calls make_big, an import through its PLT stub, so the
 * callee's body is not in the image and settles nothing about x8. make_big returns a 24-byte struct, which
 * AAPCS64 returns through the buffer x8 points at; the tests declare its prototype with --assert.
 * Build: zig cc -target aarch64-linux-gnu -O2 -g -ffile-prefix-map=$PWD=. -fPIC -shared -nostdlib \
 *            -fno-sanitize=undefined -o hiddenret_import_aarch64.so hiddenret_import_aarch64.c */
struct big { long a, b, c; };

struct big make_big(int n, ...);

long use_big(long x)
{
    struct big b = make_big(2, x, x + 1);
    return b.a + b.b * b.c;
}
