/* kuna `condfold auto`: an `if` whose whole body is another `if`, neither with
   an `else`.  Built by gcc 11.4 with `-O2 -fno-reorder-blocks-and-partition`
   and `-O0`. */
#include <stdio.h>
#include <string.h>

int gid_nobody, uid_nobody, hits, misses, last;

__attribute__((noinline, noipa)) int lookup(const char *name, int *out)
{
    hits++;
    if (name[0] == 'x')
        return -1;
    *out = (int)strlen(name) + hits;
    return 0;
}

__attribute__((noinline, noipa)) void note(int v)
{
    misses += v;
}

__attribute__((noinline, noipa)) unsigned measure(const char *s)
{
    return (unsigned)strlen(s);
}

__attribute__((noinline, noipa)) void cat(char *d, const char *s)
{
    strcat(d, s);
}

__attribute__((noinline)) int nobody(const char *name)
{
    note(1);
    if (!gid_nobody && lookup(name, &gid_nobody))
        gid_nobody = -2;
    note(2);
    return gid_nobody;
}

__attribute__((noinline)) char *path(char *ret, const char *p1, const char *p2)
{
    cat(ret, p1);
    if (p1[0] != '\0' && p1[measure(p1) - 1] != '/')
        cat(ret, "/");
    cat(ret, p2);
    return ret;
}

__attribute__((noinline)) char *chained(char *ret, const char *p1, const char *p2)
{
    cat(ret, p1);
    if (p2[0] != '\0' && p2[1] != '\0') {
        if (p1[measure(p1) - 1] != '/')
            cat(ret, "/");
    }
    cat(ret, p2);
    return ret;
}

__attribute__((noinline)) int outer_else(const char *name)
{
    note(1);
    if (!uid_nobody) {
        if (lookup(name, &uid_nobody))
            uid_nobody = -2;
    } else
        note(uid_nobody);
    note(2);
    return uid_nobody;
}

__attribute__((noinline)) int inner_else(const char *name)
{
    note(1);
    if (!uid_nobody) {
        if (lookup(name, &uid_nobody))
            uid_nobody = -2;
        else
            note(uid_nobody);
    }
    note(2);
    return uid_nobody;
}

__attribute__((noinline)) int second(const char *name)
{
    note(1);
    if (!uid_nobody) {
        if (lookup(name, &uid_nobody))
            uid_nobody = -2;
        note(3);
    }
    note(2);
    return uid_nobody;
}

__attribute__((noinline)) int kept(const char *name)
{
    int r = 0;

    note(1);
    if (hits) {
        r = lookup(name, &last);
        if (r)
            note(r);
    }
    note(2);
    return r;
}

#ifndef NESTAND_NO_MAIN
int main(int argc, char **argv)
{
    char buf[256] = "";

    gid_nobody = argc > 3;
    nobody(argv[0]);
    path(buf, argc > 2 ? "a/" : "a", "b");
    chained(buf, "c", argc > 1 ? "de" : "");
    outer_else("x");
    inner_else("nobody");
    second("x");
    printf("%s %d %d %d %d %d\n", buf, gid_nobody, uid_nobody, hits, misses, kept("xy"));
    return 0;
}
#endif
