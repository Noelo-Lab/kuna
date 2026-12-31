/* gcc -O1 -fno-inline -fno-pic -no-pie -fcf-protection=none -nostartfiles -Wl,-e,both \
   -Wl,--build-id=none viewcast_x86_64.c
   Each function touches other members of one record, so each takes it as a type
   of its own. `cell` makes a compiler that inlines the callee load the pointer
   again, and the hooks keep a callee from taking the type its one caller
   passes. `half` reads two shorts where the record holds one int. */
struct rec { int a; short b, c; long d; int e; };
struct tagged { int a, b; char tag; int e; };
struct rec *volatile cell;
void poke(struct rec *s) { cell = s; s = cell; s->a = 9; s->b = 1; s->d = 2; }
int both(struct rec *s) { s->a = 1; s->c = 5; poke(s); return s->a * 100 + s->c * 10 + s->e; }
void shift(int *p) { p[0] = p[1]; p[1] = 7; }
void (*hook)(int *) = shift;
int words(struct tagged *s) { s->a = 3; s->b = 4; s->tag = 6; shift((int *)s); return s->a * 100 + s->b * 10 + s->tag + s->e; }
void half(short *p) { p[0] = 2; p[1] = 3; }
void (*hook2)(short *) = half;
int apart(struct tagged *s) { s->a = 1; s->tag = 8; half((short *)s); return s->a + s->b * 3 + s->tag; }
void swap(struct tagged *s) { int t = s->a; s->a = s->b; s->b = t; }
int same(struct tagged *s) { s->a = 3; s->b = 4; s->tag = 6; swap(s); return s->a * 100 + s->b * 10 + s->tag; }
