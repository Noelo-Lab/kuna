/* structnest fixture: pointer members typed through the records a call
 * chain merges (x86-64).
 *
 * `main` hands one owner to `owner_name` and `owner_uid` and one job to
 * `job_owner` and `job_due`; `job_owner` passes the job's `own` member to
 * `owner_name`. `main` hands one node to `node_key` and `parent_key`, and
 * `parent_key` passes the node's `parent` member to `node_key`.
 * `structmerge flow` gives each object one record and types `own` as a
 * pointer to the owner's record and `parent` as a pointer to the node's own.
 *
 * Build (symbols kept, no DWARF):
 *   gcc -O2 -fno-inline -fno-stack-protector -fcf-protection=none \
 *       -o structnest_x86_64 structnest_x86_64.c
 */
#include <stdio.h>
#include <stdlib.h>
#define NI __attribute__((noinline))
struct owner {
    char *name;
    long uid;
    int flags;
};
struct job {
    char *title;
    int prio;
    long due;
    struct owner *own;
};
struct node {
    long key;
    char *name;
    short depth;
    struct node *parent;
};
NI long owner_name(struct owner *o) { return o->name[0] + o->flags; }
NI long owner_uid(struct owner *o) { return o->uid * 2 + o->flags; }
NI long job_owner(struct job *j) { return j->prio + owner_name(j->own); }
NI long job_due(struct job *j) { return j->title[0] + j->due; }
NI long node_key(struct node *n) { return n->key + n->name[0] + n->depth; }
NI long parent_key(struct node *n) { return n->depth + n->key + node_key(n->parent); }
int main(int argc, char **argv)
{
    struct owner *o = calloc(1, sizeof *o);
    struct job *j = calloc(1, sizeof *j);
    struct node *a = calloc(1, sizeof *a);
    struct node *b = calloc(1, sizeof *b);
    o->name = argv[0];
    o->uid = argc;
    j->title = argv[0];
    j->prio = argc & 3;
    j->due = argc * 3;
    j->own = o;
    a->name = argv[0];
    b->name = argv[0];
    b->parent = a;
    long s = owner_name(o) + owner_uid(o) + job_owner(j) + job_due(j);
    s += node_key(b) + parent_key(b);
    printf("%ld\n", s);
    return 0;
}
