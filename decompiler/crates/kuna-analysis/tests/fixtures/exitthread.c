/* kuna `exitthread` fixture: loops whose exits gcc -O2 jump-threads past the
   post-loop code (readahead, pump, fill), or gives its own copy of that
   code (reap).  Every helper logs its call in `order`.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -fno-ipa-ra -o exitthread_gcc_O2_x86_64 exitthread.c  */
#include <stdio.h>
#include <setjmp.h>

int order[64];
int norder;
long limit;
const char *feed;
jmp_buf fail_jmp;

static void note(int k)
{
  order[norder++ & 63] = k;
}

__attribute__((noinline)) long find_set(long start, long end, long *out)
{
  note(1);
  if (start + 3 > end) return 2;
  *out = start + 2;
  return start == limit ? 5 : 0;
}

__attribute__((noinline)) long find_zero(long start, long end, long *out)
{
  note(2);
  if (start + 1 >= end) return 2;
  *out = start + 1;
  return start == limit + 1 ? 7 : 0;
}

__attribute__((noinline)) long readahead_io(long start, long count)
{
  note(3);
  return count > 4 ? 9 : 0;
}

/* Every exit leaves through `if (err == 2) err = 0;`; gcc sends the
   `else if (err) break;` exit and the `out == start` exit past it. */
long readahead(long end)
{
  long start = 1, out = 0, err;

  err = find_set(start, end, &out);
  while (err == 0) {
    start = out;
    err = find_zero(start, end, &out);
    if (err == 2) {
      out = end;
      err = 0;
      if (out == start)
        break;
    } else if (err)
      break;
    err = readahead_io(start, out - start);
    if (err)
      break;
    start = out;
    err = find_set(start, end, &out);
  }
  if (err == 2)
    err = 0;
  return err;
}

__attribute__((noinline)) long step(long n)
{
  note(4);
  return n == limit ? -3 : n == limit + 2 ? 1 : 0;
}

__attribute__((noinline)) long flush(long n)
{
  note(5);
  return n == limit + 4 ? 1 : n == limit + 5 ? 6 : 0;
}

/* The `rc < 0` and `rc == 1` exits skip the post-loop `rc == 1` test;
   the `flush` exit goes through it. */
long pump(long n)
{
  long rc = 0;

  while (n-- > 0) {
    rc = step(n);
    if (rc < 0)
      break;
    if (rc == 1)
      break;
    rc = flush(n);
    if (rc)
      break;
  }
  if (rc == 1)
    rc = 0;
  return rc;
}

int slots[4];

__attribute__((noinline)) int next_pid(int *status)
{
  int c = *feed;
  note(6);
  if (c == 0)
    return -1;
  feed++;
  *status = c << 8 | 0x11;
  return c;
}

__attribute__((noinline)) void mask(int how)
{
  note(how == 2 ? 7 : 8);
}

/* The `pid == -1` exit gets its own copy of the code after the loop
   (`mask(2); *slot = 0; return ...`). */
int reap(int *slot)
{
  int pid, status = 0;

  mask(0);
  while ((pid = next_pid(&status)) != *slot && pid != -1)
    ;
  mask(2);
  *slot = 0;
  return pid == -1 ? -1 : (status & 0xff00) >> 8;
}

unsigned insize;
unsigned long bytes_in;
unsigned char inbuf[16];

__attribute__((noinline)) int read_some(unsigned char *buf, unsigned n)
{
  int c = *feed;
  note(9);
  if (c == '!')
    return -1;
  if (c == 0)
    return 0;
  feed++;
  for (unsigned i = 0; i < n && i < (unsigned)(c & 7); i++)
    buf[i] = (unsigned char)c;
  return (int)(n < (unsigned)(c & 7) ? n : (unsigned)(c & 7));
}

__attribute__((noinline, noreturn)) void read_error(void)
{
  note(10);
  longjmp(fail_jmp, 1);
}

/* The `insize < 16` exit skips the `insize == 0` test that the `len == 0`
   exit goes through. */
int fill(int eof_ok)
{
  int len;

  insize = 0;
  do {
    len = read_some(inbuf + insize, 16 - insize);
    if (len == 0)
      break;
    if (len == -1)
      read_error();
    insize += len;
  } while (insize < 16);
  if (insize == 0) {
    if (eof_ok)
      return -1;
    note(11);
    read_error();
  }
  bytes_in += insize;
  return inbuf[0];
}

#ifndef EXITTHREAD_NO_MAIN
int main(void)
{
  long r = 0;
  for (long e = 0; e < 12; e++)
    for (limit = -1; limit < 8; limit++)
      r += readahead(e);
  for (long n = 0; n < 10; n++)
    for (limit = -1; limit < 8; limit++)
      r += pump(n);
  feed = "\x03\x05";
  slots[1] = 5;
  r += reap(&slots[1]);
  feed = "\x07\x0f\x1f\x0e";
  if (!setjmp(fail_jmp))
    r += fill(0);
  printf("%ld %d\n", r, norder);
  return 0;
}
#endif
