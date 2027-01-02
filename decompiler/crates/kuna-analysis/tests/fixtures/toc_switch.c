/* Keep the import loads in separate cases so a missing case is observable
 * with xrefs --to. Build both ABIs and code models as in the fixtures README. */
extern int first, second, third, fourth, fifth, sixth;
#ifdef BYTE_KEY
int choose(const volatile unsigned char *p) {
    unsigned key = *p;
#else
int choose(unsigned key) {
#endif
    switch (key) {
    case 0: return first;
    case 1: return second;
    case 2: return third;
    case 3: return fourth;
    case 4: return fifth;
    case 5: return sixth;
    default: return -1;
    }
}
