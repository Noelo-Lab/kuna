/* A second translation unit reading the import of gotslot.c: under PPC32
 * -fPIC each unit keeps its own .got2 word for it. */
extern volatile unsigned shared_count;
unsigned read_again(void) { return shared_count; }
