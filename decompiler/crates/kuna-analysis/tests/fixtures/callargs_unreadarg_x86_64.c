/* gcc 11 -O2 -fPIC -fcf-protection=none -fno-ipa-ra -nostdlib -shared -Wl,--build-id=none,-Bsymbolic. hash_remove never reads its
 * flags, and neither does the function it calls; drop computes a value for it all the same. rem leaves the remainder of
 * its idiv in edx, where half's call finds it. */
#define NI __attribute__((noipa))
struct entry { struct entry *next; const char *name; };
NI static int same(const char *a, const char *b) { while (*a && *a == *b) a++, b++; return *a == *b; }
NI int hash_remove(const char *name, struct entry *table, int flags) { return same(name, table->name); }
NI int drop(const char *name, struct entry *table) { return hash_remove(name + 1, table->next, 0) + 1; }
NI int half(int n, int k) { return same("x", "y") + n + k; }
NI int rem(int a, int b, int c) { int q = a / b; return half(q, c) + 1; }
