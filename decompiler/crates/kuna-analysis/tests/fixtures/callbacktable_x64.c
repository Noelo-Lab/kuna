/* Fixture source for `callbacktable_x64`: a stripped static x86-64 executable
   without `.eh_frame`. The handlers in `ops` tail-call `next_op`, which is also
   reached only by a tail call, from `run` right before it, so `next_op` is in no
   function list and its table jump counts as code of `run`. `run2` and `next_op2`
   are the same with a conditional tail call. The handlers are still functions.

   Built with Ubuntu clang 14.0.0 and GNU ld and strip 2.38:

       clang -O2 -static -nostdlib -fno-pic -fno-asynchronous-unwind-tables \
           -Wl,--build-id=none,-z,max-page-size=0x1000,-z,noseparate-code \
           callbacktable_x64.c -o callbacktable_x64
       strip -R .comment callbacktable_x64 */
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
NI int next_op(int x, int y);
NI int next_op2(int x, int y);
#define H(n, next, k) NI static int n(int x, int y) { return next(helper(x + k, y) + k, 5); }
H(op_add, next_op, 1) H(op_sub, next_op, 2) H(op_div, next_op, 4) H(op_neg, next_op, 6)
H(op2_add, next_op2, 1) H(op2_sub, next_op2, 2) H(op2_div, next_op2, 4) H(op2_neg, next_op2, 6)
int (*const ops[4])(int, int) = { op_add, op_sub, op_div, op_neg };
int (*const ops2[4])(int, int) = { op2_add, op2_sub, op2_div, op2_neg };
NI int run(int x) { w = x; return next_op(x, 3); }
NI int next_op(int x, int y) { unsigned op = v; if (op < 4) return ops[op](x, y); return 0; }
NI __attribute__((minsize)) int run2(int x, int y) { w = x; if (x > 3) return next_op2(x, y); return y; }
NI int next_op2(int x, int y) { unsigned op = v; if (op < 4) return ops2[op](x, y); return 0; }
void _start(void) { v = run(v) + run2(v, 4) + d20(v, 4); for (;;); }
