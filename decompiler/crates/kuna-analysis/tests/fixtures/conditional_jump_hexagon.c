/* The return of `seek` is behind the conditional jump that closes its loop. */
struct node { int key; struct node *next; };
__attribute__((noinline)) int seek(struct node *n, int key) {
  do {
    n = n->next;
  } while (n->key != key);
  return (int)n->next + key;
}
int caller(struct node *n, int *out) {
  out[0] = seek(n, 3);
  out[1] = seek(n, 4);
  return out[0] * 5;
}
