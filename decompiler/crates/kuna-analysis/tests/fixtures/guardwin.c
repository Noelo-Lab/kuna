/* Fixture for the indexed frame store's guard window: a slot written before an
   indexed store into the same array, read after it, past the first four elements.
   gcc -O0|-O2 -fno-pic -fcf-protection=none -fno-stack-protector -c guardwin.c -o guardwin.o
   ld -e near_slot -o guardwin_gcc_O<n>_x86_64 guardwin.o                   (gcc 11.4, GNU ld 2.38) */
/* Slot 2 lies inside the first four elements. */
__attribute__((noinline)) int near_slot(int x, int k) { int a[8]; a[2] = x + 1; a[k] = 7; return a[2]; }
/* Slot 7: the store a[k] may write it. */
__attribute__((noinline)) int far_slot(int x, int k) { int a[8]; a[7] = x + 1; a[k] = 7; return a[7]; }
/* Slot 6 before a loop that may fill it. */
__attribute__((noinline)) int far_loop(int x, int n) { int a[8]; a[6] = x + 1; for (int i = 0; i < n; i++) a[i] = i; return a[6]; }
/* Slot 9 of sixteen longs. */
__attribute__((noinline)) long wide_loop(long x, int n) { long a[16]; a[9] = x * 3; for (int i = 0; i < n; i++) a[i] = x; return a[9]; }
