/* kuna `headsink` fixture: loops whose first statement the compiler computes
   once in front of the loop and again after the exit test. handle() logs its
   calls in `order`; each function returns a value the round trip compares.
   findpid, sumarr and clobber are written in assembly (gcc 11 does not
   pipeline these loops on x86-64); install is plain C whose first load gcc
   folds to the constant 2.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -o headsink_gcc_O2_x86_64 headsink.c  */
#include <stdio.h>

struct proc {
    struct proc *next;
    int pid;
};

long order[64];
int norder;

__attribute__((noipa)) void handle(long v)
{
    if (norder < 64)
        order[norder++] = v;
}

__attribute__((noipa)) int probe(long v)
{
    handle(v + 100);
    return (v & 1) == 0;
}

const unsigned char sigs[] = {2, 3, 15, 1, 13, 24};

/* The first load of sigs[] is folded to the constant 2 in front of the loop. */
void install(void)
{
    for (int i = 0; i < 6; i++) {
        int v = sigs[i];
        if (probe(v))
            handle(v);
    }
}

/* findpid's C twin: the circular list walk the assembly pipelines. */
long findpid_c(struct proc *first, int pid)
{
    struct proc *p = first;
    long n = 0;
    do {
        if (p->pid == pid)
            return n;
        n++;
        p = p->next;
    } while (p != first);
    return -1;
}

/* sumarr's C twin. */
int sumarr_c(const int *p, const int *end)
{
    int s = 0;
    do
        s += *p++;
    while (p != end);
    return s;
}

/* clobber's C twin. The first element is loaded before the store through q,
   so when q points into the array the loop must still add the old value. */
int clobber_c(int *p, int *end, int *q)
{
    int v = *p;
    int s = 0;
    *q = 7;
    for (;;) {
        s += v;
        p++;
        if (p == end)
            break;
        v = *p;
    }
    return s;
}

#ifndef HEADSINK_NO_MAIN
long findpid(struct proc *first, int pid);
__asm__(".text\n.globl findpid\n.type findpid,@function\nfindpid:\n"
        "  movl 8(%rdi), %edx\n  movq %rdi, %rcx\n  xorl %eax, %eax\n"
        ".Lfh:\n  cmpl %esi, %edx\n  je .Lfret\n  addq $1, %rax\n  movq (%rcx), %rcx\n"
        "  cmpq %rcx, %rdi\n  je .Lfnone\n  movl 8(%rcx), %edx\n  jmp .Lfh\n"
        ".Lfret:\n  ret\n"
        ".Lfnone:\n  movq $-1, %rax\n  ret\n.size findpid, .-findpid\n");

int sumarr(const int *p, const int *end);
__asm__(".text\n.globl sumarr\n.type sumarr,@function\nsumarr:\n"
        "  movl (%rdi), %ecx\n  xorl %eax, %eax\n"
        ".Lsh:\n  addl %ecx, %eax\n  addq $4, %rdi\n  cmpq %rdi, %rsi\n  je .Lsdone\n"
        "  movl (%rdi), %ecx\n  jmp .Lsh\n"
        ".Lsdone:\n  ret\n.size sumarr, .-sumarr\n");

int clobber(int *p, int *end, int *q);
__asm__(".text\n.globl clobber\n.type clobber,@function\nclobber:\n"
        "  movl (%rdi), %ecx\n  movl $7, (%rdx)\n  xorl %eax, %eax\n"
        ".Lch:\n  addl %ecx, %eax\n  addq $4, %rdi\n  cmpq %rdi, %rsi\n  je .Lcdone\n"
        "  movl (%rdi), %ecx\n  jmp .Lch\n"
        ".Lcdone:\n  ret\n.size clobber, .-clobber\n");

int main(void)
{
    struct proc ps[3] = {{&ps[1], 5}, {&ps[2], 6}, {&ps[0], 7}};
    int a[4] = {1, 2, 3, 4};
    install();
    printf("%d %ld %ld\n", norder, findpid(ps, 7), findpid_c(ps, 7));
    printf("%d %d\n", sumarr(a, a + 4), sumarr_c(a, a + 4));
    printf("%d\n", clobber(a, a + 4, a));
    return 0;
}
#endif
