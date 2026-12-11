/* kuna `exitjoin` fixture: loops whose exits reach a return block the
   duplicators split per edge (emit) or that gcc emitted twice (walk, drain).
   put() and put_ok() log each call in `order`; put_ok() fails on '!'.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -fno-ipa-ra -o exitjoin_gcc_O2_x86_64 exitjoin.c  */
#include <stdio.h>
#include <string.h>

int order[64];
int norder;
int seen;

struct node {
    int id;
    struct node *next;
};

static void note(int k)
{
    if (norder < 64)
        order[norder++] = k;
}

void put(int c)
{
    note(c);
}

int put_ok(int c)
{
    note(c);
    return c != '!';
}

/* The guard and both loop exits share one epilogue after strlen().  */
void emit(const char *p, int n)
{
    unsigned char c;

    if (n < 0)
        n = (int)strlen(p);
    while (n--) {
        c = *p++;
        if (c > 128) {
            put('M');
            c -= 128;
        }
        if (c < 32 || c == 0x7f) {
            put('^');
            c ^= 0x40;
        }
        put(c);
    }
}

/* gcc returns from the null test before the prologue, and again after it.  */
void walk(struct node *n)
{
    for (; n; n = n->next) {
        if ((n->id < 0 || n->id > 99) && n->id != 500)
            continue;
        if (n->id == seen)
            continue;
        if (seen) {
            if (!put_ok(n->id))
                continue;
            put('+');
        }
        n->id = seen;
        seen++;
    }
}

/* The failed retry leaves the loop through a return of its own.  */
void drain(const char *p, long k)
{
    while (k) {
        if (*p == 0) {
            if (!put_ok('!'))
                break;
        } else {
            put(*p++);
            k--;
        }
    }
}

#ifndef EXITJOIN_NO_MAIN
int main(void)
{
    struct node c = {3, 0}, b = {-1, &c}, a = {7, &b};
    emit("ab\x01", -1);
    walk(&a);
    drain("xy", 4);
    printf("%d %d\n", norder, seen);
    return 0;
}
#endif
