/* elf_gotedge fixtures: -fPIC shared objects whose only uses of two imported data
   objects are their addresses, which they pass to imported functions. imported_blob
   goes to free, whose parameter points to no sized type. imported_pair goes to wait
   (an int *) and to getline (a char **), two sized pointee types in one function
   (built at -O0, so each address is loaded from the import's GOT slot again).
   Linked against a library built from elf_gotedge_stub.c, which types the imports. */
typedef int pid_t;
typedef long ssize_t;
typedef unsigned long size_t;
extern void free(void *);
extern pid_t wait(int *);
extern ssize_t getline(char **, size_t *, void *);
extern char imported_blob;
extern int imported_pair;
void drop(void) { free(&imported_blob); }
pid_t both(void) { getline((char **)&imported_pair, 0, 0); return wait(&imported_pair); }
