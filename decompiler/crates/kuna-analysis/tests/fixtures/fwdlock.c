/* Wrappers that hand their parameters on to a tail call, for a parameter whose type is asserted. */
#define HID __attribute__((noinline, visibility("hidden")))
struct node { unsigned long key; unsigned int kind; unsigned int id; unsigned int flag; };

HID unsigned int flag_of(struct node *base, unsigned int kind, unsigned int id) { return base->flag + kind + id; }
HID unsigned long key_of(struct node *base, unsigned int kind, unsigned int id) { return base->key + kind + id; }
HID unsigned int mix(unsigned int seed, unsigned int kind, unsigned int id) { return (seed + kind) ^ id; }
HID double scale(double v, unsigned int k) { return v * k; }
HID void put(struct node *base, unsigned int kind, unsigned int id) { base->kind = kind + id; }

/* each returns its tail call's result */
unsigned int enabled(struct node *base, unsigned int id) { return flag_of(base, 1, id); }
unsigned long keyed(struct node *base, unsigned int id) { return key_of(base, 1, id); }
unsigned int mixed(unsigned int seed, unsigned int id) { return mix(seed, 1, id); }
/* the same in a float register */
double scaled(double v, unsigned int k) { return scale(v, k + 1); }
/* returns nothing */
void stored(struct node *base, unsigned int id) { put(base, 1, id); }
/* computes the first argument in the register the result comes back in */
unsigned int stepped(struct node *base, unsigned int id) { return flag_of(base + 1, 1, id); }
