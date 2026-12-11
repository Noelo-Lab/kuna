/* kuna `testsink` fixture: loops whose exit test the compiler schedules ahead
   of the latch's own statements. sink() logs its calls in `order` and may
   swap `table`; each function returns a value the round trip compares.
   nest is written in assembly (a loop shape gcc does not emit on x86-64).
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -o testsink_gcc_O2_x86_64 testsink.c  */
#include <stdio.h>

struct node {
    struct node *next;
    int val;
};

long order[64];
int norder;
long *table;
long spare[8] = {7, 6, 5, 4, 3, 2, 1, 0};
int ntab;
int swap_at = -1;

__attribute__((noipa)) void sink(long i, long v)
{
    if (norder < 64)
        order[norder++] = i * 1000 + v;
    if (i == swap_at)
        table = spare;
}

__attribute__((noipa)) long *fetch(int *n)
{
    *n = ntab;
    return table;
}

/* The table pointer is reloaded after each call, in a latch after the test. */
int walk(void)
{
    int n;
    if (!table)
        return -1;
    long *t = fetch(&n);
    table = t;
    for (int i = 0; i < n; i++)
        sink(i, table[i]);
    return norder;
}

/* The previous node is copied into place on the back edge. */
struct node *reverse(struct node *p)
{
    struct node *prev = 0;
    while (p) {
        struct node *n = p->next;
        p->next = prev;
        prev = p;
        p = n;
    }
    return prev;
}

/* A do-while whose next pointer is read before the current node is logged. */
int drain(struct node *p)
{
    int sum = 0;
    do {
        struct node *n = p->next;
        sum += p->val;
        sink(p->val, sum);
        p = n;
    } while (p);
    return sum;
}

/* Software-pipelined: the latch loads the next node's value, which must stay
   behind the null test. */
int sumlist(struct node *p)
{
    int s = 0;
    int v = p->val;
    for (;;) {
        s += v * 3;
        sink(s, v);
        p = p->next;
        if (!p)
            break;
        v = p->val;
    }
    return s;
}

/* The latch's value is still read after the loop. */
long lastnode(struct node *p)
{
    struct node *prev = p;
    while (p->val >= 0) {
        sink(p->val, 0);
        prev = p;
        p = p->next;
        if (!p)
            break;
    }
    return prev->val;
}

/* nest's C twin. In nest the outer latch `i++` follows the inner loop's
   bottom test, whose other edge is the inner loop's back edge: run ahead of
   that test, the step would run on every inner iteration. */
int nest_c(const int *d, int n)
{
    int s = 0;
    for (int i = 0;; i++) {
        int v = d[i];
        if (v < 0)
            s++;
        if (i == n)
            break;
        for (int k = 0; k < 3; k++) {
            if (k == 0)
                s++;
            s += 2;
        }
    }
    return s;
}

#ifndef TESTSINK_NO_MAIN
int nest(const int *d, int n);
__asm__(".text\n.globl nest\n.type nest,@function\nnest:\n"
        "  xorl %eax, %eax\n  xorl %ecx, %ecx\n"
        ".Lh:\n  movl (%rdi,%rcx,4), %edx\n  testl %edx, %edx\n  jns .Lskip\n  addl $1, %eax\n"
        ".Lskip:\n  cmpl %esi, %ecx\n  je .Ldone\n  movl $0, %r8d\n"
        ".Linner:\n  testl %r8d, %r8d\n  jne .Lb\n  addl $1, %eax\n"
        ".Lb:\n  addl $2, %eax\n  addl $1, %r8d\n  cmpl $3, %r8d\n  jne .Linner\n"
        "  addl $1, %ecx\n  jmp .Lh\n"
        ".Ldone:\n  ret\n.size nest, .-nest\n");

int main(void)
{
    long t[8] = {10, 11, 12, 13, 14, 15, 16, 17};
    struct node ns[4] = {{&ns[1], 1}, {&ns[2], 2}, {&ns[3], 3}, {0, 4}};
    table = t;
    ntab = 8;
    printf("%d\n", walk());
    printf("%d\n", reverse(ns)->val);
    printf("%d\n", drain(&ns[3]));
    printf("%d\n", sumlist(ns));
    printf("%ld\n", lastnode(&ns[3]));
    {
        int d[4] = {2, -1, 5, -3};
        printf("%d %d\n", nest(d, 3), nest_c(d, 3));
    }
    return 0;
}
#endif
