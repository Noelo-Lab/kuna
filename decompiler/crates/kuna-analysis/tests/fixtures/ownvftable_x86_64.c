/* Built without debug info: the table's type reaches `take` only through the
   prototype of `use_table` (ownvftable_x86_64_table.c). */
struct obj { void *vt; int x; long y; };
int use_table(void *, int);
__attribute__((noinline)) int take(struct obj *o) { o->x = 3; o->y = 5; return use_table(o->vt, 4) + use_table(o->vt, 5); }
static int one(void *o) { return 1; }
static int two(void *o, int k) { return k + 1; }
static void *table[2] = {one, two};
void _start(void) { struct obj q; q.vt = table; take(&q); __asm__ volatile("syscall" :: "a"(60), "D"(0)); for (;;); }
