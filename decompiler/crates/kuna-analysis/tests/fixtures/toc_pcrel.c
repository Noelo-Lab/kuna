/* PowerPC64 ELFv2 code of both kinds in one image. Under -DPCREL the unit is
 * Power10 pc-relative: r2 is an ordinary register, and the cold part GCC splits
 * from `hot` reads the fields of `shared_record` through an r2 that `hot` set
 * with a prefixed load. Without it the unit keeps the TOC pointer in r2. Build
 * commands are in the fixtures README. */
struct record { int field[8]; };
extern struct record shared_record;
#ifdef PCREL
static volatile int sink;
__attribute__((cold, noinline, noclone, noreturn)) static void stop(int a, int b, int c) {
    sink = a + b * c;
    for (;;) __asm__ volatile("nop");
}
int hot(int n, int m, int *out) {
    struct record *r = &shared_record;
    int sum = r->field[0] + m;
    if (n < 0) {
        *out = r->field[7];
        stop(r->field[3], r->field[5], r->field[6]);
    }
    out[1] = r->field[1];
    out[2] = r->field[2];
    return sum + r->field[1];
}
#else
struct record shared_record = {{1, 2, 3}};
char far_bytes[0x20000];
static volatile int near_count;
int read_near(void) { return near_count; }
#endif
