/* Fixture source for `calltailtable_x64`: a stripped static x86-64 executable
   without `.eh_frame`. The six `op_` functions are reached only through the
   range-checked tail call in `dispatch`, which has the shape of a switch, so
   only the gap walk (`aif`) finds them.

   Built with Ubuntu clang 14.0.0 and GNU ld and strip 2.38:

       clang -O2 -static -nostdlib -fno-pic -fno-asynchronous-unwind-tables \
           -Wl,--build-id=none,-z,max-page-size=0x1000,-z,noseparate-code \
           calltailtable_x64.c -o calltailtable_x64
       strip -R .comment calltailtable_x64 */
#define NI __attribute__((noinline))
volatile int v; volatile int w;
NI int leaf(int x, int y) { v = x; return v + y; }
#define F(n, next) NI int n(int x, int y) { return next(x + 1, y) + 1; }
#define G(n, next) NI int n(int x, int y) { if (x > 0x1234) return y; return next(x + 1, y) * 3 + v; }
F(c1, leaf) F(c2, c1) F(c3, c2) F(c4, c3) F(c5, c4) F(c6, c5) F(c7, c6) F(c8, c7) F(c9, c8) F(c10, c9)
F(c11, c10) F(c12, c11) F(c13, c12) F(c14, c13) F(c15, c14) F(c16, c15) F(c17, c16) F(c18, c17) F(c19, c18) F(c20, c19)
G(d1, c20) G(d2, d1) G(d3, d2) G(d4, d3) G(d5, d4) G(d6, d5) G(d7, d6) G(d8, d7) G(d9, d8) G(d10, d9)
G(d11, d10) G(d12, d11) G(d13, d12) G(d14, d13) G(d15, d14) G(d16, d15) G(d17, d16) G(d18, d17) G(d19, d18) G(d20, d19)
NI int helper(int x, int y) { v = x; return v ^ y; }
NI static int op_add(int x, int y) { return helper(x + 1, y) + 1; }
NI static int op_sub(int x, int y) { return helper(x + 2, y) + 5; }
NI static int op_mul(int x, int y) { if (x > 0x1234) return y; return leaf(x + 1, y) * 3 + v; }
NI static int op_div(int x, int y) { return leaf(x + 3, y) + 9; }
NI static int op_mod(int x, int y) { if (x > 0x1234) return y; return helper(x + 1, y) * 5 + v; }
NI static int op_neg(int x, int y) { return leaf(x + 4, y) + 11; }
int (*const ops[6])(int, int) = { op_add, op_sub, op_mul, op_div, op_mod, op_neg };
NI int dispatch(int x, int y, unsigned op) { if (op < 6) return ops[op](x, y); return 0; }
NI int uses(int x) { return dispatch(x, 3, x & 15) + d20(x, 4); }
void _start(void) { v = uses(v); for (;;); }
