/* A shared object that calls its own export through its PLT. The export has
 * default visibility, so `call_it` reaches `export_it` through `export_it@plt`.
 * Kuna's analysis loader (kuna_pltlocal) models the slot as holding this
 * object's export. Binding eagerly (-z now) only makes the slot read-only and
 * decides when the runtime resolves the symbol, not which definition wins:
 * the symbol is preemptible, and another object could interpose it.
 * Build: zig cc -target x86_64-linux-gnu.2.38 -O0 -fPIC -shared -fno-sanitize=undefined \
 *            -Wl,-z,now -Wl,-S -o pltstub_bindnow_x86_64.so pltstub_bindnow_x86_64.c
 *        llvm-objcopy --strip-debug pltstub_bindnow_x86_64.so */
#include <stdio.h>

int export_it(int x)
{
    printf("exported %d\n", x);
    return x + 1;
}

int call_it(int x)
{
    return export_it(x);
}
