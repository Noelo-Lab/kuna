// Fixture for storage comments: `result` lives in one frame slot through the
// loop, and gcc keeps it in r12d only before the loop and after it.
// gcc -g -O2 -fno-inline -fno-stack-protector -fPIE -c varhomes_copied_back.c -o a.o
// gcc -g -O2 -fno-inline -fno-stack-protector -fPIE -DSTUBS -c varhomes_copied_back.c -o b.o
// gcc -pie -nostdlib -Wl,-e,main a.o b.o -o varhomes_copied_back_x86_64.elf
// (gcc 11.4, Ubuntu 22.04)
#include <stddef.h>

struct net { unsigned int family; unsigned char b[16]; unsigned int scope; };

#ifndef STUBS
extern void report(const char *file, const char *fn, int line, int full, int level, const char *extra, const char *fmt, ...);
extern int to_addr(const char *s, struct net *n);
extern int to_net(const char *s, struct net *n, unsigned *bits);
extern int net_match(const struct net *a, const struct net *b, unsigned bits);
extern char *clone(const char *s);
extern char *split(char **s, const char *sep);
extern size_t measure(const char *s) __attribute__((const));
extern size_t count(const char *s, const char *set);
extern void release(void *p);

#define NOTE(lvl, ...) report("scan.c", __func__, __LINE__, 1, lvl, NULL, __VA_ARGS__)

int scan_list(const char *who, const char *spec)
{
  char *dupd, *cursor, *item;
  struct net target, net;
  unsigned bits;
  int result = 0, r;

  if (who != NULL && to_addr(who, &target) != 0) {
    NOTE(6, "bad address %.100s", who);
    return 0;
  }
  if ((dupd = cursor = clone(spec)) == NULL)
    return -1;
  while ((item = split(&cursor, ",")) != NULL) {
    if (*item == '\0') {
      NOTE(2, "empty item in \"%.100s\"", dupd);
      result = -1;
      break;
    }
    if (measure(item) > 49) {
      NOTE(2, "item \"%.100s\" is long", item);
      result = -1;
      break;
    }
    if (count(item, "0123456789abcdef./:") != measure(item)) {
      NOTE(2, "item \"%.100s\" is odd", item);
      result = -1;
    }
    r = to_net(item, &net, &bits);
    if (r == -1) {
      NOTE(2, "bad net \"%.100s\"", item);
      result = -1;
      break;
    } else if (r == -2) {
      NOTE(2, "bad mask \"%.100s\"", item);
      result = -1;
      break;
    } else if (r == 0 && who != NULL) {
      if (net_match(&target, &net, bits) == 0)
        result = 1;
      continue;
    }
  }
  release(dupd);
  return result;
}
#else
void report(const char *file, const char *fn, int line, int full, int level, const char *extra, const char *fmt, ...)
{ (void)file; (void)fn; (void)line; (void)full; (void)level; (void)extra; (void)fmt; }
int to_addr(const char *s, struct net *n) { (void)s; (void)n; return 0; }
int to_net(const char *s, struct net *n, unsigned *bits) { (void)s; (void)n; *bits = 0; return 0; }
int net_match(const struct net *a, const struct net *b, unsigned bits) { (void)a; (void)b; return (int)bits; }
char *clone(const char *s) { return (char *)s; }
char *split(char **s, const char *sep) { (void)sep; return *s; }
size_t measure(const char *s) { return (size_t)s; }
size_t count(const char *s, const char *set) { (void)set; return (size_t)s; }
void release(void *p) { (void)p; }
int main(void) { return 0; }
#endif
