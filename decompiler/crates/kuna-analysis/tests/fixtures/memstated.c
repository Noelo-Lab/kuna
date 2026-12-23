/* Fixture for a slot inside the bytes a library call states it writes
   past the buffer's gap: written before the call, read after it.
   gcc -O0 -fno-stack-protector -fcf-protection=none memstated.c -o memstated_gcc_O0_x86_64
   gcc -O2 -D_FORTIFY_SOURCE=2 -fno-stack-protector -fcf-protection=none memstated.c -o memstated_gcc_O2_x86_64
   (gcc 11.4) */
#include <stdlib.h>
#include <string.h>
#define KEEP __attribute__((noipa))
/* memset states 32 bytes: slot 5 is cleared. */
KEEP int fill_const(int x, int n) { int a[8]; a[5] = x + 1; memset(a, 0, 32); return a[5] + n; }
/* memset states 16 bytes: slot 5 keeps its value. */
KEEP int fill_short(int x, int n) { int a[8]; a[5] = x + 1; memset(a, 0, 16); return a[5] + n; }
/* -O2 FORTIFY: __memset_chk states the 32-byte object. */
KEEP int fill_chk(int x, int n) { int a[8]; a[5] = x + 1; memset(a, 0, n); return a[5]; }
/* -O2 FORTIFY: __strcpy_chk states the 32-byte object. */
KEEP int copy_chk(int x, const char *s) { char a[32]; a[20] = x + 1; strcpy(a, s); return a[20]; }
int main(int argc, char **argv) {
  return fill_const(argc, argc) + fill_short(argc, argc) + fill_chk(argc, argc) + copy_chk(argc, argv[0]);
}
