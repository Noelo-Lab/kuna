/* A shared object whose export takes a seventh argument on the stack, and calls it through its
 * PLT. A stub forwards stack arguments untouched, so nothing in the stub names it.
 * Build: zig cc -target x86_64-linux-gnu.2.38 -O0 -fPIC -shared -fno-sanitize=undefined \
 *            -Wl,-z,now -Wl,-S -o pltstub_stack_x86_64.so pltstub_stack_x86_64.c */
#include <stdio.h>

int export_stack(int a, int b, int c, int d, int e, int f, int g)
{
    printf("stacked %d\n", a + b + c + d + e + f + g);
    return g;
}

int call_stack(int x)
{
    return export_stack(x, 1, 2, 3, 4, 5, 6);
}
