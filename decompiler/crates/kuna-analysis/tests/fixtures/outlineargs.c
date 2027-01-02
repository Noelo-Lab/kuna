/* kuna `outline twin` fixture (issue #1972): copies of a helper that a call to it
   would print wrongly. The functions ext* are another library's, so nothing
   tells their parameters.
   - stacked passes its p to ext7 on the stack, stacked_other its q.
   - handed leaves p and q where it got them for ext3. handed_other sets both
     first, and its copy must stay. handed_same leaves them too, and a call fits.
   - settle returns nothing, and pair_zero returns {0, 5} after a copy of it.
   - one_param has one parameter and passes fail two arguments; fail reads every
     argument register, which a call to level leaves unset.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O1 -fPIC -shared -fvisibility=hidden -fcf-protection=none -nostdlib \
         -o outlineargs_gcc_O1_x86_64.so outlineargs.c  */
#include <stdarg.h>

struct pair { long x, y; };

extern __attribute__((visibility("default"))) int G;
int ext7(int a, int b, int c, int d, int e, int f, long g);
int ext3(long *t, long p, long q);
void ext1(long *t);
void extv(long *t, int n, va_list v);

#define NOINLINE __attribute__((noipa))
#define INLINE static inline __attribute__((always_inline))
#define APART __asm__ volatile("" ::: "memory")

INLINE void stack_body(long *t, long p, long q, long last)
{
    t[6] = t[1] * 5 + p;
    t[7] = p ^ q;
    t[9] = q;
    t[0] = ext7(q, p, 7, 8, 9, 1, last);
    t[5] += p - q;
    t[6] = t[1] * 5 + p;
    t[8] = p;
}
NOINLINE void stacked(long *t, long p, long q) { stack_body(t, p, q, p); }
NOINLINE long stacked_other(long *t, long p, long q) { APART; stack_body(t, p, q, q); APART; return t[1]; }

INLINE int hand_body(long *t, long p, long q)
{
    if (t[1] > 7)
        t[1] = t[2] * 3;
    t[3] += 5;
    t[5] -= t[4];
    t[7] ^= t[6] >> 3;
    t[6] = t[5] * 9;
    t[8] += t[7] * 5;
    t[4] ^= t[3] * 3;
    return ext3(t, p, q) * 3;
}
NOINLINE int handed(long *t, long p, long q) { return hand_body(t, p, q); }
NOINLINE int handed_other(long *t, long q, long p) { int r; APART; r = hand_body(t, p, G); APART; return r ^ G; }
NOINLINE int handed_same(long *t, long p, long q) { int r; APART; r = hand_body(t, p, q); APART; return r ^ G; }

INLINE void settle_body(long *t)
{
    t[3] += 5;
    t[4] ^= t[3] * 3;
    t[5] -= t[4];
    t[6] = t[5] * 9;
    if (t[1] > 7)
        t[1] = t[2] * 3;
}
NOINLINE void settle(long *t) { settle_body(t); }
NOINLINE struct pair pair_zero(long *t) { APART; settle_body(t); APART; return (struct pair){ 0, 5 }; }

INLINE long level_body(long *t) { return (t[3] - t[2]) >> 3; }
NOINLINE long level(long *t) { return level_body(t); }
/* One that reads its argument registers itself, as a compiled ... function does. */
NOINLINE void fail(long *t, int n, ...)
{
    va_list v;
    va_start(v, n);
    extv(t, n, v);
    va_end(v);
}
NOINLINE long one_param(long *t)
{
    ext1(t);
    if ((int)level_body(t) > 249)
        fail(t, 987);
    return 1;
}
