#ifdef EXPORTED
#define HID __attribute__((noinline))
#else
#define HID __attribute__((noinline, visibility("hidden")))
#endif

struct node { unsigned long key; unsigned int kind; unsigned int id; unsigned int flag; };
struct node *find(struct node *base, unsigned int kind, unsigned int id);
void lock(void);

HID _Bool has(struct node *base, unsigned int kind, unsigned int id)
{
    return find(base, kind, id) != 0;
}

_Bool has_one(struct node *base, unsigned int id)
{
    return has(base, 1, id);
}

HID unsigned char kind_b(struct node *base, unsigned int kind, unsigned int id)
{
    struct node *n = find(base, kind, id);
    return n ? n->kind : 2;
}

unsigned char kind_one(struct node *base, unsigned int id)
{
    return kind_b(base, 1, id);
}

HID signed char skind_b(struct node *base, unsigned int kind, unsigned int id)
{
    struct node *n = find(base, kind, id);
    return n ? n->kind : -2;
}

signed char skind_one(struct node *base, unsigned int id)
{
    return skind_b(base, 1, id);
}

HID unsigned short flag_h(struct node *base, unsigned int kind, unsigned int id)
{
    struct node *n = find(base, kind, id);
    return n ? n->flag : 2;
}

unsigned short flag_one(struct node *base, unsigned int id)
{
    return flag_h(base, 1, id);
}

HID short sflag_h(struct node *base, unsigned int kind, unsigned int id)
{
    struct node *n = find(base, kind, id);
    return n ? n->flag : -2;
}

short sflag_one(struct node *base, unsigned int id)
{
    return sflag_h(base, 1, id);
}

HID unsigned char mix_b(unsigned char seed, unsigned int kind, unsigned int id)
{
    return (seed + kind) ^ id;
}

unsigned char mixed_b(unsigned char seed, unsigned int id)
{
    return mix_b(seed, 1, id);
}

_Bool has_locked(struct node *base, unsigned int id)
{
    lock();
    return has(base, 1, id);
}

_Bool has_if(struct node *base, unsigned int id)
{
    if (!id)
        return 0;
    return has(base, 1, id);
}

_Bool has_called(struct node *base, unsigned int id)
{
    _Bool r = has(base, 1, id);
    lock();
    return r;
}
