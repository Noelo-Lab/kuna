/* Fixture source for `gapwalkswitch_i386`: a stripped static i386 executable
   without `.eh_frame`. `pick` is called through a computed address, so only the
   gap walk (`aif`) finds it, and before its jump table is read the gap walk also
   takes five of its case blocks for functions (they open like c1..c20). A
   gap-walk entry on a case is no evidence that the table dispatches to
   functions. `here` opens with `call .+5; pop %eax`, the program-counter read
   clang puts at the start of i386 PIC functions, which is no jump thunk.

   Built with Ubuntu gcc 11.4.0 and GNU strip 2.38:

       gcc -m32 -O2 -fno-pic -no-pie -fno-optimize-sibling-calls -fno-stack-protector \
           -fcf-protection=none -fno-reorder-blocks-and-partition -nostdlib -static \
           -Wl,-z,max-page-size=0x1000,--build-id=none \
           -o gapwalkswitch_i386 gapwalkswitch_i386.c
       strip -R .eh_frame -R .note.gnu.property gapwalkswitch_i386
*/

#define F(n, next) __attribute__((noinline)) int n(int x) { emit(1, 2, 3, 4, 5, 6); return next(7); }
#define G(n, next) __attribute__((noinline)) int n(int x) { if (x > 0x1234) return x; return next(x + 1) + 1; }
#define E(k) emit(1, k, 3, 4, 5, 6)
volatile int v;
int (*emit)(int, int, int, int, int, int);
__attribute__((noinline)) int leaf(int x) { v = x; return emit(x, 0, 0, 0, 0, 0); }
F(c1, leaf) F(c2, c1) F(c3, c2) F(c4, c3) F(c5, c4) F(c6, c5) F(c7, c6) F(c8, c7) F(c9, c8) F(c10, c9)
F(c11, c10) F(c12, c11) F(c13, c12) F(c14, c13) F(c15, c14) F(c16, c15) F(c17, c16) F(c18, c17) F(c19, c18) F(c20, c19)
G(d1, c20) G(d2, d1) G(d3, d2) G(d4, d3) G(d5, d4) G(d6, d5) G(d7, d6) G(d8, d7) G(d9, d8) G(d10, d9)
G(d11, d10) G(d12, d11) G(d13, d12) G(d14, d13) G(d15, d14) G(d16, d15) G(d17, d16) G(d18, d17) G(d19, d18) G(d20, d19)
__attribute__((noinline)) static int helper(int x) { v = x; return v ^ 0x55; }
int pick(int n) {
    int r = 3;
    switch (n) {
    case 0: break;
    case 1: r += 5;
    case 2: r ^= v;
    case 3: r *= 7; break;
    case 4: return E(54) ^ 7;
    case 5: return E(65) + 9;
    case 6: return E(76) | 1;
    case 7: return helper(E(87));
    case 8: return E(98) - 1;
    case 9: return E(99) * 3;
    default: return 0;
    }
    return r;
}
int here(void);
__asm__(".text\n.p2align 4\n.type here,@function\nhere:\n\tcall 1f\n1:\tpop %eax\n\tadd $1, %eax\n\tret\n");
void _start(void) {
    int (*f)(int);
    __asm__("mov $pick+1, %0\n\tdec %0" : "=r"(f));
    v = d20(v) + f(v) + here();
    for (;;);
}
