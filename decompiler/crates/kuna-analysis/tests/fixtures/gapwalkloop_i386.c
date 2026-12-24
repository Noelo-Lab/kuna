/* Fixture source for `gapwalkloop_i386`: a stripped static i386 executable without
   `.eh_frame`. `run` loops over opcodes and has no stack frame at its table jump,
   like `dispatch` in `calltailtable_x64`. It is called through a computed address,
   so only the gap walk (`aif`) finds it, and it also takes the case blocks, which
   open like c1..c20, for functions. They go back into the loop, so the table is a
   switch of `run`.

   Built with Ubuntu gcc 11.4.0 and GNU strip 2.38:

       gcc -m32 -O2 -fno-pic -no-pie -fno-optimize-sibling-calls -fno-stack-protector \
           -fcf-protection=none -fno-asynchronous-unwind-tables -nostdlib -static \
           -Wl,-z,max-page-size=0x1000,--build-id=none \
           -o gapwalkloop_i386 gapwalkloop_i386.c
       strip -R .note.gnu.property -R .comment gapwalkloop_i386
*/

#define F(n, next) __attribute__((noinline)) int n(int x) { emit(1, 2, 3, 4, 5, 6); return next(7); }
#define G(n, next) __attribute__((noinline)) int n(int x) { if (x > 0x1234) return x; return next(x + 1) + 1; }
volatile int v;
const unsigned *ops;
int (*emit)(int, int, int, int, int, int);
__attribute__((noinline)) int leaf(int x) { v = x; return emit(x, 0, 0, 0, 0, 0); }
F(c1, leaf) F(c2, c1) F(c3, c2) F(c4, c3) F(c5, c4) F(c6, c5) F(c7, c6) F(c8, c7) F(c9, c8) F(c10, c9)
F(c11, c10) F(c12, c11) F(c13, c12) F(c14, c13) F(c15, c14) F(c16, c15) F(c17, c16) F(c18, c17) F(c19, c18) F(c20, c19)
G(d1, c20) G(d2, d1) G(d3, d2) G(d4, d3) G(d5, d4) G(d6, d5) G(d7, d6) G(d8, d7) G(d9, d8) G(d10, d9)

/* int run(int x), with a stack frame only around its test and each case's call. */
#define CASE(k) ".p2align 4\n3" #k ":\tsub $20, %esp\n\tpush $6\n\tpush $5\n\tpush $4\n\tpush $3\n\tpush $" #k "\n" \
    "\tpush $1\n\tcall *emit\n\tadd %eax, v\n\tadd $44, %esp\n\tjmp 1b\n"
__asm__(".p2align 4\n.globl run\n.type run,@function\nrun:\n"
        "\tsub $12, %esp\n\tmov 16(%esp), %eax\n\tcmp $0x1234, %eax\n\tjg 4f\n\tadd $12, %esp\n"
        "1:\tmov ops, %eax\n\tmov (%eax), %ecx\n\tadd $4, %eax\n\tmov %eax, ops\n"
        "\tcmp $5, %ecx\n\tja 2f\n\tjmp *9f(,%ecx,4)\n"
        CASE(0) CASE(1) CASE(2) CASE(3) CASE(4) CASE(5)
        "4:\tadd $12, %esp\n2:\tmov v, %eax\n\tret\n.size run, .-run\n"
        ".section .rodata\n.p2align 2\n9:\t.long 30b, 31b, 32b, 33b, 34b, 35b\n.text\n");
void _start(void) {
    int (*f)(int);
    __asm__("mov $run+1, %0\n\tdec %0" : "=r"(f));
    v = d10(v) + f(v);
    for (;;);
}
