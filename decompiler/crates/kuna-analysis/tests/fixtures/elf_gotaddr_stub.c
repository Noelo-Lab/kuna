/* The library elf_gotaddr is linked against, so the imports it leaves undefined
   take their types: wait a function, imported_counter an object. */
typedef int pid_t;
pid_t wait(int *status) { return *status; }
int imported_counter;
