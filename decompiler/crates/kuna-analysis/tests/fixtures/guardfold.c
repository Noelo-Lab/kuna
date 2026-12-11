/* kuna `guardfold` fixture: a guard whose limit test first computes its operand.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -o guardfold_gcc_O2_x86_64 guardfold.c  */
#include <stddef.h>

struct state {
    unsigned long hold;
    unsigned bits;
};

struct iface {
    unsigned char num;
    unsigned char alt;
};

struct config {
    unsigned char count;
    struct iface *items;
};

/* Two limit checks in one guard: the second computes its operand first. */
__attribute__((noipa)) int prime(struct state *s, int bits, int value)
{
    if (bits < 0) {
        s->hold = 0;
        s->bits = 0;
        return 0;
    }
    if (bits > 16 || s->bits + (unsigned)bits > 32)
        return -2;
    value &= (1L << bits) - 1;
    s->hold += (unsigned)value << s->bits;
    s->bits += bits;
    return 0;
}

/* The source names the entry first and compares two values: two guards. */
__attribute__((noipa)) int pick(struct config *cfg, unsigned i, unsigned char want)
{
    struct iface *p;

    if (i >= cfg->count)
        return -1;
    p = &cfg->items[i];
    if (p->num <= want)
        return -1;
    p->alt = want;
    p->num -= want;
    cfg->count--;
    cfg->items = p;
    return 0;
}

#ifndef GUARDFOLD_NO_MAIN
int main(int argc, char **argv)
{
    struct state s = { 0, 0 };
    struct iface it[2] = { { 3, 0 }, { 1, 0 } };
    struct config cfg = { 2, it };

    (void)argv;
    return prime(&s, argc, 5) + pick(&cfg, (unsigned)argc, 1) + (int)s.bits;
}
#endif
