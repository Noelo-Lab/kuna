/* PowerPC64 accesses through the TOC pointer r2: a local datum too far from
 * the TOC base for one displacement, a store, the address of a datum, and a
 * call through a pointer, which under ELFv1 loads the callee's TOC pointer
 * into r2 and reloads the caller's after it, and a constant table, which LLD
 * maps in the image's first page. Build commands are in the fixtures README. */
static char far_bytes[0x20000];
static volatile int near_count;
static const int primes[8] = {2, 3, 5, 7, 11, 13, 17, 19};

int read_far(void) { return far_bytes[0x1fff0]; }
void write_far(char x) { far_bytes[0x1fff0] = x; }
char *far_address(void) { return &far_bytes[0x1fff0]; }
int read_near(void) { return near_count; }
int prime(unsigned i) { return primes[i & 7]; }
int through(int (*f)(int), int x) {
    int a = f(x);
    return a + near_count;
}
