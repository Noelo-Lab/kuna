typedef __SIZE_TYPE__ size_t;
extern size_t strlen(const char *);
extern int memcmp(const void *, const void *, size_t);
extern void free(void *);
extern int unknown(int);

size_t length(const char *s) { return strlen(s); }
int compare(const void *a, const void *b, size_t n) { return memcmp(a, b, n); }
void discard(const char *s) { (void)strlen(s); }
void release(void *p) { free(p); }
int unstated(int i) { return unknown(i); }
int reset(const char *s) { (void)strlen(s); return 0; }
size_t plus(const char *s) { return strlen(s) + 1; }
double separate(const char *s) { (void)strlen(s); return 1.5; }
void store_after(const char *s, int *p) { (void)strlen(s); *p = 42; }
size_t conditional(const char *s) { return s ? strlen(s) : 0; }

__attribute__((disable_tail_calls, weak, visibility("protected")))
size_t regular(const char *s) { return strlen(s); }

void literal(void) { (void)strlen("fixed"); }

static volatile int seen;
__attribute__((noinline, visibility("hidden")))
int record(int x) { seen = x; return x; }

void local_discard(int x) { (void)record(x); }

static void discard_callback(const char *s) { (void)strlen(s); }
void (*callback)(const char *) = discard_callback;

void replaced(const char * volatile s) {
    s = "fixed";
    (void)strlen(s);
}
