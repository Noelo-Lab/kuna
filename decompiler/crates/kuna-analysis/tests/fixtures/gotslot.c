/* Position-independent accesses to globals through their GOT slots: an
 * undefined import, a defined global, a function pointer, and an access
 * repeated after a call. Build commands are in the fixtures README. */
extern volatile unsigned shared_count;
extern int shared_step(int);
volatile unsigned own_count = 19;
int (*handler)(int);

unsigned read_shared(void) { return shared_count; }
void write_shared(unsigned x) { shared_count = x; }
unsigned read_own(void) { return own_count; }
int through_handler(int x) { return handler(x); }
unsigned twice(unsigned x) {
    unsigned a = shared_count;
    shared_step(1);
    return a + own_count + x;
}
