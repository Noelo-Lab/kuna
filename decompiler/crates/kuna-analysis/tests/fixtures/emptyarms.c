int mark(int *);
int *pick(int *p, int n) {
  int *r;
  if (n < 2) r = p + 4;
  else { if (mark(p)) r = p; else r = p; }
  return r;
}
