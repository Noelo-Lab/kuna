/* kuna `nestedexit` fixture: an inner loop whose exit on one test gcc threads
   to the enclosing loop's head. getl() copies the next line of `feed` into
   `line`.
   Built with gcc -O0 -fno-inline -o nestedexit_gcc_O0_x86_64 nestedexit.c  */
#include <stdio.h>
#include <string.h>

const char *feed;
int seen;

static char line[64];

/* Copies the next feed line into line; -1 at the end of the feed. */
__attribute__((noinline)) int getl(void) {
  int n = 0;
  if (*feed == 0)
    return -1;
  while (*feed && *feed != '\n' && n < 63)
    line[n++] = *feed++;
  if (*feed == '\n')
    feed++;
  line[n] = 0;
  return n;
}

__attribute__((noinline)) int is_space(int c) { return c == ' ' || c == '\t'; }

/* The number of the first line whose first word is key, or -1; seen is the
   length of the last first word looked at. */
__attribute__((noinline, optimize("O2"))) int firstword(const char *key) {
  int found = -1, n = 0;
  int len;
  while ((len = getl()) != -1) {
    char *start, *end;
    n++;
    if (line[len - 1] == '.')
      line[len - 1] = 0;
    start = line;
    while (*start && is_space(*start))
      start++;
    if (!*start)
      continue;
    end = start;
    while (*end && !is_space(*end))
      end++;
    seen = end - start;
    if (*end)
      *end++ = 0;
    if (!strcmp(key, start)) {
      found = n;
      break;
    }
  }
  return found;
}

#ifndef NESTEDEXIT_NO_MAIN
int main(int argc, char **argv) {
  feed = argc > 1 ? argv[1] : "a b\n  \n c d e\n#x\nf";
  printf("%d %d\n", firstword(argc > 2 ? argv[2] : "c"), seen);
  return 0;
}
#endif
