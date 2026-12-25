/* See README.md. */
#include <stdarg.h>

__attribute__((noinline)) int ten(int a, int b, int c, int d, int e, int f, int g, int h, int i, int j) {
  return a - b + c * d - e + f * g - h * i + j;
}

/* How many arguments follow `op` depends on it, as with libedit's `el_set` and `history`. */
__attribute__((noinline)) int set(int *o, int op, ...) {
  va_list ap;
  int r = 0;
  va_start(ap, op);
  switch (op) {
  case 0:
    r = va_arg(ap, int);
    break;
  case 1:
    r = va_arg(ap, int);
    r = r * va_arg(ap, int) + va_arg(ap, int);
    break;
  case 2:
    r = va_arg(ap, int);
    r = r * va_arg(ap, int) - va_arg(ap, int);
    r = r * va_arg(ap, int) + va_arg(ap, int);
    break;
  }
  va_end(ap);
  o[op] = r;
  return r;
}

/* Each call of `set` passes less than the call of `ten` left on the stack. */
int leftover(int *out, int *in) {
  int a = in[0], b = in[1], c = in[2], d = in[3], e = in[4];
  int r = ten(1, 2, 3, 4, a, b, c, d, e, a);
  r += set(out, 0, b);
  r += set(out, 1, c, d, e);
  out[4] = a;
  out[5] = b;
  out[6] = c;
  out[7] = d;
  return r;
}

/* The slots `set` is given are all stored for it. */
int passed(int *out, int *in) {
  int a = in[0], b = in[1], c = in[2], d = in[3], e = in[4];
  out[4] = a;
  out[5] = b;
  out[6] = c;
  out[7] = d;
  out[8] = e;
  return set(out, 2, a, b, c, d, e) + 1;
}

/* The locals lie at the stack pointer, where `set` could reach a `va_arg`. */
int locals(int *out, int x) {
  volatile int a[4];
  int r;
  a[0] = x;
  a[1] = 3;
  a[2] = x + 1;
  r = set(out, 0, 2);
  return r + a[0] + a[1] + a[2];
}

__attribute__((noinline)) int twelve(int a, int b, int c, int d, int e, int f, int g, int h, int i, int j, int k, int l) {
  return a - b + c * d - e + f * g - h * i + j * k - l;
}

/* Eight named parameters leave no register to save on AArch64. */
__attribute__((noinline)) int set_far(int *o, int b, int c, int d, int e, int f, int g, int op, ...) {
  va_list ap;
  int r = b - c + d * e - f + g;
  va_start(ap, op);
  switch (op) {
  case 0:
    r += va_arg(ap, int);
    break;
  case 1:
    r = r * va_arg(ap, int) + va_arg(ap, int);
    r = r * va_arg(ap, int) - va_arg(ap, int);
    break;
  }
  va_end(ap);
  o[op] = r;
  return r;
}

int leftover_far(int *out, int *in) {
  int a = in[0], b = in[1], c = in[2], d = in[3];
  int r = twelve(1, 2, 3, 4, 5, 6, 7, 8, a, b, c, d);
  r += set_far(out, 1, 2, 3, 4, 5, 6, 0, b);
  out[4] = a;
  out[5] = b;
  out[6] = c;
  out[7] = d;
  return r;
}
