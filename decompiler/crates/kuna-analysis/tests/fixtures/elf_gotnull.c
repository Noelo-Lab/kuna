/* elf_gotnull fixtures: -fPIC shared objects that read an imported data symbol
   named NULL, the name the export's prelude defines as a macro, through its
   R_*_GLOB_DAT GOT slot, beside a function that reads an ordinary import. Linked
   against a library built from elf_gotnull_stub.c, which types the imports. */
extern void *NULL;
extern int imported_counter;
void *get_null(void) { return NULL; }
int get_counter(void) { return imported_counter; }
