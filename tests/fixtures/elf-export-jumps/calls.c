extern void free(void *);
extern unsigned long strlen(const char *);

void release(void *p) { free(p); }
unsigned long measure(const char *p) { return strlen(p) + 1; }
