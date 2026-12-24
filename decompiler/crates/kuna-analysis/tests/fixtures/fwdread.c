#define HID __attribute__((noinline, visibility("hidden")))

struct node { unsigned long key; unsigned int kind; unsigned int id; unsigned int flag; };
extern int touched;
extern struct node *pool;
struct node *step(struct node *base, struct node *from);
void note(void);

HID _Bool chk(struct node *base, unsigned int kind, unsigned int id)
{
    return base->kind == kind + id;
}

_Bool chk_one(struct node *base, unsigned int id)
{
    return chk(base, 1, id);
}

HID unsigned char kind_b(struct node *base, unsigned int kind, unsigned int id)
{
    return base->kind + kind + id;
}

unsigned char kind_one(struct node *base, unsigned int id)
{
    return kind_b(base, 1, id);
}

HID signed char skind_b(struct node *base, unsigned int kind, unsigned int id)
{
    return base->kind + kind + id;
}

signed char skind_one(struct node *base, unsigned int id)
{
    return skind_b(base, 1, id);
}

HID unsigned short flag_h(struct node *base, unsigned int kind, unsigned int id)
{
    return base->flag + kind + id;
}

unsigned short flag_one(struct node *base, unsigned int id)
{
    return flag_h(base, 1, id);
}

HID short sflag_h(struct node *base, unsigned int kind, unsigned int id)
{
    return base->flag + kind + id;
}

short sflag_one(struct node *base, unsigned int id)
{
    return sflag_h(base, 1, id);
}

HID _Bool below(int x, int y)
{
    return x < y;
}

_Bool below_seven(int x)
{
    return below(x, 7);
}

HID _Bool digit(unsigned char c, int radix)
{
    return (unsigned int)(c - '0') < (unsigned int)radix;
}

_Bool digit_seven(unsigned char c)
{
    return digit(c, 7);
}

HID _Bool wdigit(unsigned short c, int radix)
{
    return (unsigned int)(c - '0') < (unsigned int)radix;
}

_Bool wdigit_seven(unsigned short c)
{
    return wdigit(c, 7);
}

_Bool chk_after(struct node *base, unsigned int id)
{
    _Bool r = chk(base, 1, id);
    touched = 1;
    return r;
}

HID _Bool flagged(struct node *base)
{
    return base->flag & 1;
}

_Bool flagged_set(struct node *base)
{
    touched = 1;
    return flagged(base);
}

HID _Bool idle(void)
{
    return touched == 0;
}

_Bool is_idle(void)
{
    return idle();
}

HID _Bool same(struct node *base)
{
    return base->flag == 1;
}

_Bool same_step(struct node *base)
{
    return same(step(base, pool + 11));
}

_Bool cond_same(struct node *base, int sel)
{
    if (sel)
        touched = 1;
    return same(base);
}

_Bool two_calls(struct node *base, int sel)
{
    if (sel) {
        note();
        return idle();
    }
    return same(base);
}

_Bool same_sw(struct node *base, int sel)
{
    switch (sel) {
    case 0:
        return same(base);
    case 1:
        return idle();
    case 2:
        touched = 4;
        return same(base);
    default:
        return idle();
    }
}

unsigned char kind_set(struct node *base)
{
    touched = 1;
    return kind_b(base, 1, 2);
}

HID unsigned char uc(struct node *base)
{
    return (unsigned char)base->flag;
}

HID signed char sc(struct node *base)
{
    return (signed char)base->flag;
}

HID unsigned int wide(struct node *base)
{
    return base->id;
}

_Bool ext_b(struct node *base);

HID unsigned char pick(struct node *base, int sel)
{
    if (sel)
        return uc(base);
    return same(base);
}

HID unsigned char pick2(struct node *base, int sel)
{
    if (sel)
        return same(base);
    return uc(base);
}

unsigned char pick_fw(struct node *base, int sel)
{
    return pick(base, sel);
}

int pick_big(struct node *base, int sel)
{
    return pick(base, sel) > 9;
}

signed char pick_sc(struct node *base, int sel)
{
    if (sel == 7)
        return sc(base);
    return same(base);
}

unsigned int pick_wide(struct node *base, int sel)
{
    if (sel)
        return wide(base);
    return same(base);
}

unsigned char pick3(struct node *base, int sel)
{
    switch (sel) {
    case 0:
        return same(base);
    case 1:
        return uc(base);
    default:
        return flagged(base);
    }
}

_Bool pick_ext(struct node *base, int sel)
{
    if (sel)
        return ext_b(base);
    return same(base);
}
