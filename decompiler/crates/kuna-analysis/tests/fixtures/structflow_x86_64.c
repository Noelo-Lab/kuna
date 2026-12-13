/* structflow fixture: one record passed down a call chain, each function
 * reading a different part of it (x86-64).
 *
 * `job_name` reads the name and the length, `job_due` the name and the deadline,
 * and `job_run` the name, the owner and the flags before it hands the same
 * pointer to both. No reader's fields contain another's, so the ledger alone
 * gives each its own record; `structmerge flow` joins the three through the
 * two calls and gives every reader the union.
 *
 * Build (symbols kept, no DWARF):
 *   gcc -O2 -fno-inline -fno-stack-protector -fcf-protection=none \
 *       -o structflow_x86_64 structflow_x86_64.c
 */
#include <stdio.h>
#include <stdlib.h>
#define NI __attribute__((noinline))
struct job {
    char *name;
    long len;
    int flags;
    int prio;
    long due;
    char *owner;
};
NI long job_name(struct job *j) { return j->name[0] + j->len; }
NI long job_due(struct job *j) { return j->name[1] * j->due; }
NI long job_run(struct job *j)
{
    long s = j->owner[0] + j->flags + j->name[2];
    return s + job_name(j) + job_due(j);
}
int main(int argc, char **argv)
{
    struct job *j = calloc(1, sizeof *j);
    j->name = argv[0];
    j->owner = argc > 1 ? argv[1] : argv[0];
    j->len = argc;
    j->due = argc * 3;
    j->flags = argc & 1;
    printf("%ld\n", job_run(j));
    return 0;
}
