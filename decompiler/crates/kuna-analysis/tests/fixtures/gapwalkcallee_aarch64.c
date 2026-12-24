/* Fixture source for `gapwalkcallee_aarch64`: a stripped static AArch64
   executable without `.eh_frame`, where the only callers of `helper` are two
   functions reached through a function-pointer table. Their `paciasp` prologue
   matches no start pattern, so only the gap walk (`aif`) finds them; the
   direct `bl helper` inside them makes `helper` a function too. c1..c20 are
   reached by direct calls from `_start` and give the gap walk its
   fingerprint corpus.

   Built with Ubuntu aarch64-linux-gnu-gcc 13.3.0 and GNU strip 2.42:

       aarch64-linux-gnu-gcc -O2 -mbranch-protection=pac-ret -nostdlib -static \
           -Wl,-z,max-page-size=0x1000,--build-id=none \
           -o gapwalkcallee_aarch64 gapwalkcallee_aarch64.c
       aarch64-linux-gnu-strip -R .eh_frame gapwalkcallee_aarch64

   SHA-256 07807a177d720373c81e31668f049c20d2d2f9e5586db51698e71e1f450ebbfe. */

#define F(n, next) __attribute__((noinline)) int n(int x) { return next(x + 1) + 1; }
volatile int v;
__attribute__((noinline)) int leaf(int x) { v = x; return v; }
F(c1, leaf) F(c2, c1) F(c3, c2) F(c4, c3) F(c5, c4) F(c6, c5) F(c7, c6) F(c8, c7) F(c9, c8) F(c10, c9)
F(c11, c10) F(c12, c11) F(c13, c12) F(c14, c13) F(c15, c14) F(c16, c15) F(c17, c16) F(c18, c17) F(c19, c18) F(c20, c19)
__attribute__((noinline)) static int helper(int x) { v = x; return v ^ 0x55; }
int h1(int x) { int y = helper(x); return y + helper(x + y); }
int h2(int x) { int y = helper(x); return y - helper(x - y); }
int (*const table[])(int) = { h1, h2 };
void _start(void) { v = c20(v) + table[v & 1](v); for (;;); }
