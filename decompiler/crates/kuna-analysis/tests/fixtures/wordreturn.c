/* gcc 11.4 -O2 -fno-pie -no-pie -static -nostdlib -fno-asynchronous-unwind-tables -fcf-protection=none -Wl,-e,entry wordreturn.c -o wordreturn_x86_64
   clang 14 -O2 --target=aarch64-linux-gnu -fno-asynchronous-unwind-tables -c wordreturn.c -o wordreturn_a64.o */
#define NI __attribute__((noinline))
const char greeting[] = "hello";
NI int status(long *g) { if (g[1] == 3) return -1; if (g[1] == 4) return 0; return 7; }
NI int failed(long *g) { g[2] = 1; return -1; }
NI unsigned shifted(unsigned *g) { if (g[1] == 3) return 0xffffffffu; return g[2] >> 4; }
NI unsigned magic(long *g) { if (g[1] == 3) return 0xdeadbeefu; return 7; }
NI long whole(long *g) { if (g[1] == 3) return 4294967295L; return g[2]; }
NI long wide(long *g) { if (g[1] == 3) return -1; g[2] = 0; return 7; }
NI const char *name(long *g) { if (g[1] == 3) return greeting; return 0; }
long entry(long *g) { return status(g) + failed(g) + shifted((unsigned *)g) + magic(g) + whole(g) + wide(g) + (long)name(g); }
