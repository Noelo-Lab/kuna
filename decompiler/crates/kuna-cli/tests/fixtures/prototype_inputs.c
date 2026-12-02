#include <stdarg.h>

struct Mix { unsigned level; };
struct Swatch { unsigned serial; struct Mix mix; };
extern unsigned weigh(const struct Mix *);

unsigned score(const unsigned *scale, const struct Swatch *sample) {
    return *scale + weigh(&sample->mix) + sample->serial;
}

extern unsigned blend(unsigned, unsigned);
unsigned reset_input(unsigned x) { return blend(x, 7); }
unsigned preserve(unsigned x) {
    __asm__ volatile ("" ::: "rbx", "r12");
    return x + 1;
}

struct Triple { long a, b, c; };
struct Triple fill(long x) { return (struct Triple){x, x + 1, x + 2}; }

struct Pair { long a, b; };
long pair_sum(struct Pair p) { return p.a + p.b; }

unsigned sum_tail(unsigned n, ...) {
    va_list args;
    va_start(args, n);
    unsigned v = va_arg(args, unsigned);
    va_end(args);
    return v + n;
}

unsigned sixth(unsigned a, unsigned b, unsigned c, unsigned d, unsigned e, unsigned f) {
    return f;
}
void store_value(unsigned *p, unsigned v) { *p = v; }
