/* `ptrptr` fixture: arrays of pointers and pointer out-parameters, whose
 * elements are loaded and stored as pointers -- plus controls that must keep
 * their word type: a record of one pointer and one count, a list node read
 * through itself, a word array holding small numbers beside a pointer, a
 * record of two pointers and a count, and an out-parameter set to the
 * distance between two pointers.  `w_files` (kmod's depmod_output loop) calls
 * through the second field of records its static cursor walks; reloads of the
 * cursor read only the first field, the name, so the cursor is typed
 * `char **`, and the call must still be cast to a function pointer.  `r_flush`
 * reads only the first field of a record, a `FILE *`, and states `FILE **` to
 * its callers; `r_arith`, `r_inc` and `r_mix` pass the record on and compute
 * with its integer fields, so the statement must not reach them.  `v_live`
 * and `v_prev` take `main`'s own `char **argv`, a type the option did not
 * make: `v_live` skips the `(char *)-1` sentinel, which is no number, and
 * `v_prev` reads only `p[-1]`, which this audit alone would take for a record
 * field, so the declared type must reach it either way.
 *
 * Build (non-PIE at 0x30000000, -x drops the local symbols):
 *   gcc -O2 -fno-inline -fno-builtin -fno-pie -no-pie -Wl,-Ttext-segment=0x30000000 -Wl,-x \
 *       -o ptrptr_gcc_O2_x86_64 ptrptr_x86_64.c
 *   gcc -O0 -fno-builtin -fno-pie -no-pie -Wl,-Ttext-segment=0x30000000 -Wl,-x \
 *       -o ptrptr_gcc_O0_x86_64 ptrptr_x86_64.c
 *
 * The witnesses are the functions named `w_*`, the controls `c_*`; `main`
 * runs them all and prints one line.  PTRPTR_NO_MAIN leaves `main` out, for
 * the round trip in kuna-cli/tests/ptrptr_round_trip.rs.
 */
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define NI __attribute__((noinline))

NI int w_cmp(char **a, char **b) { return strcmp(*a, *b); }

NI int w_args(int argc, char **argv) {
    if (argc < 2) return -1;
    return (int)strlen(argv[1]) + (strcmp(argv[0], "x") == 0);
}

NI int w_walk(char **argv) {
    int n = 0;
    while (*argv) n += (int)strlen(*argv++);
    return n;
}

NI int w_out(char **out, char *s) { *out = strchr(s, '='); return *out != 0; }

NI int w_grow(void **buf, size_t n) {
    void *p = realloc(*buf, n);
    if (!p) return -1;
    *buf = p;
    return 0;
}

NI int out_a(void *d, FILE *f) { return fputs("a\n", f) < 0 ? -1 : 0; }
NI int out_b(void *d, FILE *f) { return fputs((char *)d, f) < 0 ? -1 : 0; }

NI int w_files(void *d, FILE *out, int dfd) {
    static const struct outfile {
        const char *name;
        int (*cb)(void *d, FILE *f);
    } *itr, files[] = { { "f.a", out_a }, { "f.b", out_b }, { 0, 0 } };
    int err = 0;
    for (itr = files; itr->cb != 0; itr++) {
        FILE *fp = out;
        char tmp[64] = "";
        if (fp == 0) {
            snprintf(tmp, sizeof tmp, "%s.%i", itr->name, getpid());
            int fd = openat(dfd, tmp, O_CREAT | O_WRONLY | O_TRUNC, 0644);
            if (fd < 0) continue;
            fp = fdopen(fd, "wb");
            if (fp == 0) { close(fd); continue; }
        }
        int r = itr->cb(d, fp);
        if (fp == out) continue;
        fclose(fp);
        if (r < 0) {
            fprintf(stderr, "could not write %s\n", itr->name);
            err = -1;
            break;
        }
        renameat(dfd, tmp, dfd, itr->name);
    }
    return err;
}

struct rec { char *name; long count; };

NI long c_rec(struct rec *r) { return (long)strlen(r->name) * r->count; }

struct node { struct node *next; };

NI int c_list(struct node *p) {
    int n = 0;
    while (p) { p = p->next; n++; }
    return n;
}

NI long c_words(long *w, int n) {
    long s = 0;
    for (int i = 1; i < n; i++) s += w[i] * 2;
    return s + (long)strlen((char *)w[0]);
}

struct db { char *head; char *tail; long stamp; };

NI void c_db(struct db *d, char *h, long t) { d->head = strchr(h, '='); d->tail = strrchr(h, 'l'); d->stamp = t; }

NI void c_span(long *out, char *s) { char *e = strchr(s, '='); *out = e - s; }

struct ctx { FILE *f; long n; unsigned long u; char *name; long m; };

NI int r_flush(struct ctx *c) { return fflush(c->f); }
NI long r_arith(struct ctx *c, long k) { r_flush(c); c->n = c->n + k; c->m = c->m + 3; return c->n + c->m; }
NI void r_inc(struct ctx *c) { r_flush(c); c->n++; c->u += 9; c->m -= 2; }
NI long r_mix(struct ctx *c, int i) { r_flush(c); long *p = &c->n; return p[i] + 1; }

NI long v_live(char **t, int n) {
    long s = 0;
    for (int i = 0; i < n; i++) {
        if (t[i] == (char *)-1) continue;
        s += (long)strlen(t[i]);
    }
    return s;
}

NI char *v_prev(char **p) { return p[-1]; }

#ifndef PTRPTR_NO_MAIN
int main(int argc, char **argv) {
    char *av[] = { "x", "he=llo", "go", 0 };
    char *o = 0;
    void *b = 0;
    struct rec r = { "abc", 3 };
    struct node n2 = { 0 }, n1 = { &n2 };
    long w[3] = { (long)"four", 5, 7 };
    struct db d;
    long span = 0;
    w_out(&o, av[1]);
    w_grow(&b, 16);
    c_db(&d, av[1], 42);
    c_span(&span, av[1]);
    printf("%d %d %d %s %d %ld %d %ld %s %ld %ld %d\n", w_cmp(&av[0], &av[1]), w_args(3, av), w_walk(av), o,
           b != 0, c_rec(&r), c_list(&n1), c_words(w, 3), d.tail, d.stamp, span, w_files("b\n", stdout, AT_FDCWD));
    free(b);
    struct ctx x = { stdout, argc, (unsigned long)argc, av[0], argc };
    r_inc(&x);
    printf("%ld %ld\n", r_arith(&x, argc), r_mix(&x, 1));
    printf("%ld %s\n", v_live(argv, argc), v_prev(argv + 1));
    return argc > 99 ? (int)(long)argv[0] : 0;
}
#endif
