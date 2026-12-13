/* The library elf_gotedge is linked against, so the imports it leaves undefined
   take their types: free, wait and getline functions, imported_blob and
   imported_pair objects. */
typedef int pid_t;
typedef long ssize_t;
typedef unsigned long size_t;
void free(void *p) { (void)p; }
pid_t wait(int *status) { return *status; }
ssize_t getline(char **line, size_t *n, void *stream) { (void)line; (void)n; (void)stream; return 0; }
char imported_blob;
int imported_pair;
