/* kuna `prototype` call-site check fixture (kuna_lockedcallargs.rs): f1 and g2
   are local, so gcc's interprocedural register allocation knows f1 leaves the
   argument registers alone and keeps g2's arguments in them across the call to
   f1: ipa_loop sets esi to 7 for g2 before calling f1, and ipa2 holds f1's
   first result in r9d across the second call to f1. tail3 sets esi for t3 only.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-pie -no-pie -o lockedcallargs_gcc_O2_x86_64 lockedcallargs.c  */
#define NI __attribute__((noinline))
volatile int sink;

NI int f1(int a) { return a * 3; }
NI int g2(int a, int b) { sink = a; return a + b; }
NI int ipa_loop(int n) { int s = 0; for (int i = 0; i < n; i++) s += g2(f1(i), 7); return s; }
NI int ipa2(int x, int y) { int r = f1(x); int q = f1(y); return g2(r, q) + g2(q, 7); }
NI int t3(int a, int b, int c) { sink = c; return a + b; }
NI int tail3(int a) { return t3(a, 2, 3); }

int main(int argc, char **argv)
{
    (void)argv;
    sink = ipa_loop(argc) + ipa2(argc, argc + 1) + tail3(argc);
    return 0;
}
