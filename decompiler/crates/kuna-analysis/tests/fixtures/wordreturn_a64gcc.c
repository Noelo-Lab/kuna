/* aarch64-linux-gnu-gcc 12.2.0 (Debian 12.2.0-14) -O2 -fno-asynchronous-unwind-tables -c wordreturn_a64gcc.c -o wordreturn_a64gcc.o
   gcc writes a 64-bit constant below 2^32 through x0 (`mov x0,#0xffffffff`, `mov x0,#0x80000000`)
   and an int through w0 (`mov w0,#-1`); see tests/stages/kuna-wordreturn.xml. */
#define NI __attribute__((noinline))
NI unsigned long umax(long *g) { if (g[1] == 3) return 0xffffffffUL; g[2] = 0; return 0; }
NI long lbit(long *g) { if (g[1] == 3) return 0x80000000L; g[2] = 0; return 0; }
NI int ineg(long *g) { if (g[1] == 3) return -1; g[2] = 0; return 0; }
