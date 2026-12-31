/* A Hexagon object file with each kind of reference a compiler emits. */
extern int counter, limit(int);
extern const char *names[];
static int table[4] = {3, 5, 7, 9};
__attribute__((noinline)) int own(int a, int b) { return a * b + table[b & 3]; }
int calls(int a, int b, int c) { return own(a, b) - own(c, a); }
int asks(int a) { return limit(a + 1) + counter; }
int tail(int a) { return limit(a * 5); }
int skips(int a, int b) { return a ? limit(b) : b; }
const char *name(unsigned i) { return i < 4 ? names[i] : "none"; }
int (*const own_ptr)(int, int) = own;
