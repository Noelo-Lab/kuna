/* Fixture for a return tail left after the copies taildup put at its gotos.
   gcc -O2 -fno-pic -fcf-protection=none -fno-stack-protector -c deadtail.c -o deadtail.o
   ld -e scan_groups -o deadtail_gcc_O2_x86_64 deadtail.o                  (gcc 11.4, GNU ld 2.38) */
struct vol { void *dev; unsigned ngroups; unsigned long nblocks; };
volatile unsigned long sink;
static char maps[64];
#define LOG(x) (sink = sink * 31 + (unsigned long)(x))
__attribute__((noinline)) long map_new(struct vol *v, void **map) { *map = maps; LOG(1); return v->nblocks == 3 ? 5 : 0; }
__attribute__((noinline)) void map_free(void *map) { LOG((char *)map - maps + 2); }
__attribute__((noinline)) long group_loc(struct vol *v, unsigned g, unsigned long *a, unsigned long *b, unsigned *n) {
  *a = g * 8 + (v->nblocks & 1 ? 5000 : 0); *b = g & 1 ? g * 8 + 1 : 0; *n = g & 3; LOG(g);
  return g == 6 && (v->nblocks & 2) ? 9 : 0;
}
__attribute__((noinline)) long mark(void *map, unsigned long b) { LOG(b); return b > 4096 ? 22 : 0; }
__attribute__((noinline)) long mark_range(void *map, unsigned long b, unsigned n) { LOG(b + n); return b + n > 60 ? 22 : 0; }
__attribute__((noinline)) long find_set(void *map, unsigned long lo, unsigned long hi, unsigned long *out) { *out = lo + 3; LOG(lo); return lo + 3 > hi ? 2 : 0; }
__attribute__((noinline)) long find_clear(void *map, unsigned long lo, unsigned long hi, unsigned long *out) { *out = lo + 2; LOG(hi); return lo + 2 > hi ? 2 : 0; }
__attribute__((noinline)) long prefetch(void *dev, unsigned long at, unsigned long n) { LOG(at + n); return dev && at == 4 ? 4 : 0; }
static long fetch_marked(struct vol *v, void *map) {
  unsigned long lo = 1, hi = v->nblocks - 1, at;
  long err = find_set(map, lo, hi, &at);
  while (err == 0) {
    lo = at;
    err = find_clear(map, lo, hi, &at);
    if (err == 2) { at = hi; err = 0; if (at == lo) break; }
    else if (err) break;
    err = prefetch(v->dev, lo, at - lo);
    if (err) break;
    lo = at;
    err = find_set(map, lo, hi, &at);
  }
  if (err == 2) err = 0;
  return err;
}
/* Every exit frees the map: the shared free-and-return tail. */
long scan_groups(struct vol *v, int flags, unsigned start, unsigned count) {
  unsigned long a, b; unsigned n, end = start + count; void *map = 0; long err;
  if (flags & ~3) return 22;
  if (end > v->ngroups) end = v->ngroups;
  if (flags == 0) return 0;
  err = map_new(v, &map);
  if (err) return err;
  for (unsigned g = start; g < end; g++) {
    err = group_loc(v, g, &a, &b, &n);
    if (err) break;
    if (flags & 1) { err = mark(map, a); if (err) break; }
    if (flags & 2) { err = mark_range(map, b ? b : a, n); if (err) break; }
  }
  if (!err) err = fetch_marked(v, map);
  map_free(map);
  return err;
}
