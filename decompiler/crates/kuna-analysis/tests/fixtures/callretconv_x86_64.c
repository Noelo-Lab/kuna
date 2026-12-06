/* (kuna callrettype) A call whose result the caller keeps at the type its
 * callee returns, or at one C converts it to without a cast, prints no cast.
 * Each caller below refuses the callee's statement as a vote (a variable tied
 * to a global, a void * the caller offsets) but holds the result at the type
 * the listing declares for the callee, or as a pointer to an object where the
 * callee returns void *, or as a void * where it returns a char *.
 * The controls keep their cast: a void * result read through in place, and a
 * result kept as a pointer to another type.
 * The round-trip test in kuna-cli/tests/decompile_all_cli.rs compiles the
 * functions as kuna prints them, with the option off and on, and checks both
 * print what this program prints:
 *
 *   |tmp . 46
 *   40 30
 *   7 -3 12
 *
 * Built with:
 *   gcc   -O0 -o callretconv_gcc_O0_x86_64   callretconv_x86_64.c
 *   gcc   -O2 -o callretconv_gcc_O2_x86_64   callretconv_x86_64.c
 *   clang -O0 -o callretconv_clang_O0_x86_64 callretconv_x86_64.c
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define NI __attribute__((noinline))

/* a char * result in a variable the function ties to a global */
char *cur_dir;
NI char *dup_str(const char *s) {
  size_t n = strlen(s);
  char *p = malloc(n + 1);
  if (!p)
    abort();
  for (size_t i = 0; i < n; i++)
    p[i] = s[i] == '/' ? '|' : s[i];
  p[n] = 0;
  return p;
}
NI char *set_dir(const char *s) {
  char *old = cur_dir;
  char *d = s ? dup_str(s) : dup_str(".");
  if (old && old != d)
    free(old);
  cur_dir = d;
  return d;
}

/* a void * result kept as a pointer to a record the caller fills */
struct node {
  long key;
  struct node *next;
  long weight;
};
NI void *xalloc(size_t n) {
  void *p = calloc(1, n);
  if (!p)
    abort();
  return p;
}
NI struct node *push(struct node *head, long key) {
  struct node *n = xalloc(sizeof *n);
  n->key = key;
  n->next = head;
  n->weight = key * 3;
  return n;
}
NI long sum_nodes(struct node *n) {
  long s = 0;
  for (; n; n = n->next)
    s += n->key + n->weight;
  return s;
}

/* a void * result kept as an array of long the caller indexes */
NI long fill_squares(long n) {
  long *a = xalloc(n * sizeof(long));
  long s = 0;
  for (long i = 0; i < n; i++)
    a[i] = i * i;
  for (long i = 0; i < n; i++)
    s += a[i];
  free(a);
  return s;
}

/* control: a void * result read through in place keeps its cast */
NI long fresh_word(long v) {
  long *p = xalloc(sizeof(long));
  long r = *(long *)xalloc(sizeof(long)) + v;
  free(p);
  return r;
}

/* control: a result kept as a pointer to another type keeps its cast */
NI long *long_slot(long *p, long i) {
  p[i] += 1;
  return &p[i];
}
NI int low_byte(long *p, long i) {
  unsigned char *b = (unsigned char *)long_slot(p, i);
  return b[0] + b[1];
}

int main(void) {
  struct node *h = NULL;
  for (long k = 1; k <= 4; k++)
    h = push(h, k);
  long arr[3] = {0x0102, 0x0304, 0x0506};
  long w1 = fresh_word(7);
  long w2 = fresh_word(-3);
  printf("%s ", set_dir("/tmp"));
  printf("%s ", set_dir(NULL));
  printf("%d\n", cur_dir[0]);
  printf("%ld %ld\n", sum_nodes(h), fill_squares(5));
  printf("%ld %ld %d\n", w1, w2, low_byte(arr, 2));
  return 0;
}
