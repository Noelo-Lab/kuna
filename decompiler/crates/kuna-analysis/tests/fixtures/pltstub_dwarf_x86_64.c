/* A lazily bound library with debug info, which names each PLT stub's prototype
 * with its export's, so every stub declares one of its own. The stub's jump
 * still reaches the export.
 * Build: gcc -g -O2 -fPIC -shared -nostdlib -Wl,-z,lazy -Wl,--build-id=none -fcf-protection=none \
 *            -ffile-prefix-map=$PWD=. -o pltstub_dwarf_x86_64.so pltstub_dwarf_x86_64.c */
__attribute__((noinline)) double scale(double x, int times)
{
    return x * times;
}

__attribute__((noinline)) void put(int *to, long value)
{
    *to = (int)value;
}

int use(int x)
{
    int slot;
    put(&slot, x);
    return slot + (int)scale(x, 3);
}
