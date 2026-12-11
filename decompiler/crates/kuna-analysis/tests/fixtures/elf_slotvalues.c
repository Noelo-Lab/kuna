/* elf_slotvalues fixtures: -fPIC shared objects that store the addresses of two
   imported functions, one imported data object and one untyped weak import, each
   loaded from the import's R_*_GLOB_DAT GOT slot (undefined here), into globals
   the object hides, so the stores themselves go through no slot. They are linked
   against a library built from elf_slotvalues_stub.c, which types the imports. */
typedef long ssize_t;
typedef unsigned long size_t;
extern ssize_t read(int, void *, size_t);
extern void *memcpy(void *, const void *, size_t);
extern int imported_counter;
extern void hook(void) __attribute__((weak));
__attribute__((visibility("hidden"))) ssize_t (*g_read)(int, void *, size_t);
__attribute__((visibility("hidden"))) void *(*g_copy)(void *, const void *, size_t);
__attribute__((visibility("hidden"))) int *g_counter;
__attribute__((visibility("hidden"))) void (*g_hook)(void);
void setup(void) {
    g_read = read;
    g_copy = memcpy;
    g_counter = &imported_counter;
    g_hook = hook;
}
