/* The library elf_slotvalues is linked against, so the imports it leaves
   undefined take their types: read and memcpy functions, imported_counter an
   object. hook is not defined here, so it stays untyped. */
typedef long ssize_t;
typedef unsigned long size_t;
ssize_t read(int fd, void *buf, size_t n) { (void)fd; (void)buf; return (ssize_t)n; }
void *memcpy(void *d, const void *s, size_t n) { (void)s; (void)n; return d; }
int imported_counter;
