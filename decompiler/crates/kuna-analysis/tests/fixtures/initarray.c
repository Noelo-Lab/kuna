/* A constructor and a destructor reached only through the init and fini
 * arrays. LLD leaves the array words zero and states each address in the
 * addend of a relative relocation. Build commands are in the fixtures README. */
static volatile int count;
__attribute__((constructor)) static void count_up(void) { count++; }
__attribute__((destructor)) static void count_down(void) { count--; }
void _start(void) {}
