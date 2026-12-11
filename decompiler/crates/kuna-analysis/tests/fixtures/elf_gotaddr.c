/* elf_gotaddr fixtures: -fPIC shared objects whose only use of the imported data
   object imported_counter is to take its address, which they pass to the imported
   wait (the address is loaded from the import's R_*_GLOB_DAT GOT slot). Linked
   against a library built from elf_gotaddr_stub.c, which types the imports. */
typedef int pid_t;
extern pid_t wait(int *);
extern int imported_counter;
pid_t reap(void) { return wait(&imported_counter); }
