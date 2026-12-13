/* A GNU ld shared object whose bound PLT stub forwards to an export that names
 * a synthesized structure the `structsynth` sweep later supersedes. `get_ab`
 * mints the four-field structure, `big` supersedes it, and `use_ab` calls
 * `get_ab` through `get_ab@plt` (in `.plt.sec`, ahead of `.text`). The sweep
 * forgets `get_ab`'s statement and decompiles the stub again, which must come
 * after `get_ab` states again, or the stub drops the return.
 * Build: gcc -O2 -fPIC -shared -fno-inline -fno-optimize-sibling-calls \
 *            -fcf-protection=full -Wl,-z,now -Wl,-z,noseparate-code \
 *            -o pltstub_sweep_x86_64.so pltstub_sweep_x86_64.c
 *        strip --strip-all pltstub_sweep_x86_64.so */
struct S { char *p; int a; int b; long c; short d; long e; char f; long g; };

__attribute__((noinline)) long get_ab(struct S *s) { return *s->p + s->a + s->b + s->c; }

__attribute__((noinline)) long use_ab(struct S *s) { return get_ab(s) * 3; }

__attribute__((noinline)) long big(struct S *s)
{
    return *s->p + s->a + s->b + s->c + s->d + s->e + s->f + s->g;
}
