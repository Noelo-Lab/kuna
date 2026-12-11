struct node { unsigned long key; unsigned int kind; unsigned int id; unsigned int flag; };
struct node *find(struct node *base, unsigned int kind, unsigned int id);

__attribute__((noinline)) unsigned int flag_of(struct node *base, unsigned int kind, unsigned int id)
{
    struct node *n = find(base, kind, id);
    return n ? n->flag : 2;
}

unsigned int enabled(struct node *base, unsigned int id)
{
    return flag_of(base, 1, id);
}

__attribute__((optimize("no-optimize-sibling-calls"))) unsigned int called(struct node *base, unsigned int id)
{
    return flag_of(base, 1, id);
}

__attribute__((noinline)) unsigned long key_of(struct node *base, unsigned int kind, unsigned int id)
{
    struct node *n = find(base, kind, id);
    return n ? n->key : 2;
}

unsigned long keyed(struct node *base, unsigned int id)
{
    return key_of(base, 1, id);
}

__attribute__((noinline)) unsigned int mix(unsigned int seed, unsigned int kind, unsigned int id)
{
    return (seed + kind) ^ id;
}

unsigned int mixed(unsigned int seed, unsigned int id)
{
    return mix(seed, 1, id);
}

__attribute__((noinline)) unsigned int count(unsigned int seed, unsigned int kind, unsigned int id)
{
    struct node *n = find(0, kind, id);
    return n ? n->flag : 2;
}

unsigned int pick(unsigned int seed, unsigned int id)
{
    return id > 4 ? mix(seed, 1, id) : count(seed, 2, id);
}

double scale(double v, unsigned int k);

__attribute__((noinline)) float third(double v, double w, unsigned int k)
{
    return (float)scale(w, k);
}

float fthird(double v, double w)
{
    return third(v, w + 1.0, 3);
}

static __attribute__((noinline)) void lock(struct node *base)
{
    base->kind = 1;
}

__attribute__((noinline)) unsigned int flag_at(struct node *base)
{
    return base->flag ^ 5;
}

unsigned int relay(struct node *base)
{
    lock(base);
    return flag_at(base);
}

extern unsigned int g;

__attribute__((noinline, visibility("hidden"))) unsigned int get(void)
{
    return g * 3;
}

__attribute__((noinline, visibility("hidden"))) void setk(struct node *base, double v)
{
    base->key = (unsigned long)v;
}

unsigned int keep(struct node *base, double v)
{
    setk(base, v * 2.0);
    return get();
}

unsigned int both_ways(struct node *base, unsigned int id, double v)
{
    if (id)
        return flag_of(base, 1, id);
    setk(base, v * 2.0);
    return get();
}

__attribute__((noreturn)) void fail(struct node *base, double v);

unsigned int guarded(struct node *base, unsigned int id, double v)
{
    if (!id)
        fail(base, v * 2.0);
    return flag_of(base, 1, id);
}

unsigned int ext(unsigned int seed, unsigned int k);

__attribute__((noinline, visibility("hidden"))) unsigned int fwd_u(unsigned int seed, unsigned int k, unsigned int id)
{
    return ext(seed, k) ^ id;
}

__attribute__((noinline, visibility("hidden"))) unsigned int twice(unsigned int seed)
{
    return seed * 2;
}

void tick(void);

/* handed passes get's result on to fwd_u; last calls tick, which takes nothing, before twice. */
__asm__(
"	.text\n"
"	.globl handed\n	.type handed,%function\n"
"handed:	stp x29, x30, [sp, -16]!\n	mov x29, sp\n	bl get\n	mov w1, 1\n	mov w2, 7\n	ldp x29, x30, [sp], 16\n	b fwd_u\n"
"	.size handed,.-handed\n"
"	.globl last\n	.type last,%function\n"
"last:	stp x29, x30, [sp, -16]!\n	mov x29, sp\n	mov w1, 3\n	bl tick\n	ldp x29, x30, [sp], 16\n	b twice\n"
"	.size last,.-last\n");
