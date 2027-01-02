/* A program's own `struct vftable_t`, built with debug info. */
typedef struct vftable_t { int (*slot_a)(void *); int (*slot_b)(void *, int); } vftable_t;
int sink;
__attribute__((noinline)) int use_table(vftable_t *t, int k) { sink += k; return t->slot_a(0) + t->slot_b(0, k); }
