/* A shared object whose exports call each other through their PLT stubs, where an export's
 * parameter type comes only from the export it tail-calls: `count` jumps to `length@plt`, and
 * `length` walks its argument as a list, so `count`'s own decompile types the argument from
 * `length`'s contract, stated before `count`'s pipeline runs.
 * Build (zig 0.16.0): zig cc -target x86_64-linux-gnu.2.38 -O2 -fPIC -shared -fsemantic-interposition \
 *            -fno-sanitize=undefined -Wl,-z,now -Wl,-S -o pltstub_alone_x86_64.so pltstub_alone_x86_64.c */
struct node { struct node *next; int value; };

__attribute__((noinline)) int length(struct node *n)
{
    int k = 0;
    for (; n; n = n->next)
        k++;
    return k;
}

__attribute__((noinline)) int count(void *list) { return length(list); }

int call_count(void *list) { return count(list) + 1; }
