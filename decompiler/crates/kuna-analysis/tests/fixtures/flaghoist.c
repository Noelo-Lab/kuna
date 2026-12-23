/* kuna `flaghoist` fixture: a flag set before a two-operand test and again
   inside it, used after a later call.
   Built with gcc -Os -fno-crossjumping -fno-inline -o flaghoist_gcc_Os_x86_64 flaghoist.c  */
struct dev { int type; int addr; };

int calls;

__attribute__((noinline)) void prep(struct dev *d)
{
    calls += d->type;
}

__attribute__((noinline)) int probe(struct dev *d)
{
    calls++;
    return d->addr > 0x70 && (calls & 2);
}

/* Gives an I2C device without an address the default one, and takes it back
   when the probe fails. */
__attribute__((noinline)) void detect(struct dev *d)
{
    int applied = 0;
    prep(d);
    if (d->type == 1 && d->addr == 0) {
        d->addr = 0x76;
        applied = 1;
    }
    if (!probe(d) && applied)
        d->addr = 0;
}

#ifndef FLAGHOIST_NO_MAIN
#include <stdio.h>

int main(int argc, char **argv)
{
    struct dev d = {argc, 0};
    detect(&d);
    printf("%d %d\n", d.addr, calls);
    return 0;
}
#endif
