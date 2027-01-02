/* kuna `outline twin` fixture (issue #1972): helpers gcc inlines at some sites
   and keeps out of line, with what a call in place of the copy has to keep.
   - sum_log calls out and stores; call_sum goes on to use its third argument.
   - fill writes an array in a loop; fill_mul inlines it, and fill_keep goes on
     to use the last value of v, which the out-of-line copy only stores.
   - low_byte returns a byte; byte_add and byte_pick inline it.
   - wide takes an int and a long; wide_mul passes its third argument and its
     second, and multiplies by its first.
   - red_zone is a leaf that keeps a local below the stack pointer across its
     copy of low_byte, where a call would push its return address.
   - cells and mid_store are assembly: mid_store is cells with a store through
     a third pointer between cells' store and its next load, which may be to the
     same address as either, so no call can stand for the two sides of it.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fcf-protection=none -o outlinecall_gcc_O2_x86_64 outlinecall.c  */

int total, other;
long seen;

__attribute__((noipa)) int ext(int a, int b) { seen = seen * 3 + a; return a * 2 - b + other; }
__attribute__((noipa)) void note(long v) { seen ^= v + total; }

int sum_log(int a, int b)
{
    int r = ext(a, b);
    note(r * 3);
    total += r;
    return ext(r, b) ^ a;
}

void fill(unsigned char *p, int n, int v)
{
    for (int i = 0; i < n; i++) {
        p[i] = (unsigned char)(v * i + p[i]);
        v ^= p[i] << 2;
    }
    total = v;
    other ^= n;
}

unsigned char low_byte(unsigned a, unsigned b)
{
    unsigned r = a * 31 + b;
    r ^= r >> 9;
    r = r * 17 + (a ^ b);
    return (unsigned char)(r >> 3);
}

unsigned long wide(unsigned a, unsigned long b)
{
    unsigned long r = a;
    if (b & 0x80)
        r |= b << 32;
    r *= 0x9E3779B97F4A7C15UL;
    return r ^ (r >> 29) ^ b;
}

int call_sum(int a, int b, int c) { return sum_log(a, b) + c; }
int fill_mul(unsigned char *p, int n, int v, int w) { fill(p, n, v ^ w); return w * n; }
int fill_keep(unsigned char *p, int n, int v) { fill(p, n, v); return p[3] + total; }
int byte_add(unsigned a, unsigned b) { return low_byte(a, b) + 1; }
int byte_pick(unsigned a, unsigned b, int c) { unsigned char r = low_byte(b, a); total = c; return r == 7 ? c : r; }
long wide_mul(unsigned a, unsigned long b, unsigned c) { return wide(c, b) * a; }

int red_zone(unsigned a, unsigned b)
{
    volatile long keep = a;
    int r = low_byte(a, b);
    return r + (int)keep;
}

/* int cells(int *p, int *q) and int mid_store(int *p, int *q, int, int, int *r) */
#define CELLS(name, middle) \
    ".globl " name "\n.type " name ", @function\n" name ":\n" \
    "  mov (%rdi), %eax\n  imul $7, %eax, %eax\n  add $3, %eax\n  mov %eax, (%rdi)\n" middle \
    "  mov (%rsi), %edx\n  lea (%rdx,%rdx,2), %edx\n  xor %edx, %eax\n  mov %eax, %ecx\n" \
    "  sar $2, %ecx\n  add %ecx, %eax\n  mov %eax, (%rsi)\n  ret\n.size " name ", .-" name "\n"
int cells(int *p, int *q);
int mid_store(int *p, int *q, int c, int d, int *r);
__asm__(".text\n" CELLS("cells", "") CELLS("mid_store", "  movl $9, (%r8)\n"));

#ifndef OUTLINECALL_NO_MAIN
int main(int argc, char **argv)
{
    unsigned char p[16] = { 1, 2, 3 };
    int p1 = argc, p2 = 3;
    return red_zone(argc, 2) + cells(&p1, &p2) + mid_store(&p1, &p2, 0, 0, &p2) + call_sum(argc, 1, 2) + fill_mul(p, argc, 3, 4) + fill_keep(p, argc, 5) + byte_add(argc, 6)
         + byte_pick(argc, 7, 8) + (int)wide_mul(argc, 9, 10) + argv[0][0];
}
#endif
