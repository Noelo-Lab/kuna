/* structheadless fixture: partial views of one object (x86-64).
 *
 * `setup` and `tick` each read their own members of a `struct dev` past its
 * start, and `main` hands both the address of the global `D` -- whose symbol is
 * stripped, so kuna names it `dat_<addr>` -- while `bump` takes `&D.id` as an
 * `int *` and `main` reads `D.mode` and `D.id` itself.
 *
 * `back` reads two members of a `struct S` past its start and hands on the
 * address 8 bytes before it, which a record would print as an element of the
 * record array before it.
 *
 * `g8` reads two members of a `struct S` past its start; `f8` reads two others
 * and hands its pointer to `g8` whole, and `k8` reads three and hands it on
 * whole to `g8` and `f8`.
 *
 * Build (function symbols kept, `D` stripped, no DWARF):
 *   gcc -O2 -fno-inline -fno-stack-protector -fcf-protection=none \
 *       -o structheadless_views_x86_64 structheadless_views_x86_64.c
 *   objcopy --strip-symbol=D structheadless_views_x86_64
 */
#include <stdio.h>
#define NI __attribute__((noipa))
struct dev { int id; int mode; int rate; long count; };
struct dev D;
NI void setup(struct dev *d, int r) { d->mode = 3; d->rate = r; }
NI long tick(struct dev *d) { d->count += d->rate; return d->count; }
NI void bump(int *p) { p[0] += 1; }
struct S { long a; long b; int c; int d; long e; int f; int x; };
NI long g8(struct S *p) { return p->e * 2 + p->f; }
NI long f8(struct S *p) { long r = g8(p); return r + p->b + p->c; }
NI long k8(struct S *p) { return g8(p) + f8(p) + p->d * 3 + p->e + p->b; }
NI void sinkp(void *p) { __asm__ volatile("" : : "r"(p) : "memory"); }
NI long back(struct S *p) { sinkp((char *)p - 8); return p->b + p->e; }
int main(int argc, char **argv)
{
    (void)argv;
    struct S s = { 1, 2 + argc, 3, 4, 5, 6, 7 };
    setup(&D, argc);
    bump(&D.id);
    tick(&D);
    printf("%ld %d %d %ld %ld\n", tick(&D), D.mode, D.id, k8(&s), back(&s));
    return 0;
}
