/* A shared object that calls its own export through its PLT, where the export
 * takes and returns nothing. Kuna recovers `void tick(void)` for it, which
 * protoorder does not state, so the stub's call has no statement.
 * Build: zig cc -target x86_64-linux-gnu.2.38 -O0 -fPIC -shared -fno-sanitize=undefined \
 *            -Wl,-z,now -Wl,-S -o pltstub_void_x86_64.so pltstub_void_x86_64.c */
int ticks;

void tick(void)
{
    ticks++;
}

void call_tick(void)
{
    tick();
}
