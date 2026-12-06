/* Choices between two constants that gcc -O2 computes without a branch. */
struct box { long pad; int flag; };
int mode;

int set_filename(const char *k) { if (k == 0) return -10; return 0; }
int pick_size(const struct box *b) { return b->flag ? 5 : 4; }
int scaled(unsigned short s, unsigned short t) { return s != t ? 4 : 1; }
int sign_of(int v) { return v == 10 ? 1 : -1; }
int compare_id(int v) { return v == 0 ? 0x2cc : -1; }
int offset_of(int v) { return v == 0 ? 0x5c : 0x2f; }
unsigned int below(unsigned int a, unsigned int b) { return a < b ? 0xffffff00u : 0; }
int borrow_mask(unsigned int a, unsigned int b) { if (a < b) return -1; return 0; }
long wide(long x) { if (x == 0) return 16; return 24; }
unsigned long wide_borrow(unsigned long a, unsigned long b) { return a < b ? 0xfffffffffffffff0UL : 7; }
void set_mode(int x) { mode = x == 0 ? 1 : 2; }
int two_flags(int a, int b) { return (a == 0) + (b == 0); }
void use(int v);
void pass_arg(int x) { use(x > 9 ? 7 : 3); }
static const unsigned int keys[4] = {1, 0x80000000u, 0xffffffffu, 7};
long guarded(unsigned int k) { for (int i = 0; i < 4; i++) if (keys[i] == k) return i; return -1; }
