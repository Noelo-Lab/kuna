/* structctor fixture: the record a function returns (x86-64).
 *
 * `job_new` returns the job it allocated or NULL, and `job_open` hands that
 * job on. `job_due` reads the job's `title` and `due`, and `job_wait` reads
 * the `hold` of the job `job_open` returns. `structmerge flow` gives the four
 * one record: both constructors return it.
 *
 * The rest return something else beside or instead of a record:
 * `job_code` a negative error code, `job_inner` the address of a member,
 * and `box_new` a block whose first word is a tag, which `put_point` and
 * `put_text` fill as two different records.
 *
 * Build (symbols kept, no DWARF):
 *   gcc -O1 -fno-inline -fno-stack-protector -fcf-protection=none \
 *       -o structctor_x86_64 structctor_x86_64.c
 */
#include <stdio.h>
#include <stdlib.h>
#define NI __attribute__((noinline))
struct job {
    char *title;
    int prio;
    int kind;
    long due;
    long hold;
};
struct point {
    int tag;
    int x;
    long y;
};
struct text {
    int tag;
    char *s;
    short n;
};
NI struct job *job_new(char *title, int prio)
{
    struct job *j = malloc(sizeof *j);
    if (!j)
        return NULL;
    title[0] = 'j';
    j->title = title;
    j->prio = prio;
    j->kind = prio & 3;
    j->due = prio * 3L;
    return j;
}
NI struct job *job_open(char *title) { return title ? job_new(title, title[1]) : NULL; }
NI long job_due(struct job *j) { return j->title[0] + j->prio + j->due; }
NI long job_wait(char *title)
{
    struct job *j = job_open(title);
    if (!j)
        return 0;
    j->hold = title[2];
    return job_due(j) + j->kind;
}
NI long job_code(char *title, int prio)
{
    if (prio < 0)
        return -22;
    struct job *j = malloc(sizeof *j);
    if (!j)
        return -12;
    title[0] = 'c';
    j->title = title;
    j->prio = prio;
    j->kind = 1;
    j->due = 7;
    return (long)j;
}
NI void *job_inner(char *title, int prio)
{
    struct job *j = malloc(sizeof *j);
    if (!j)
        return NULL;
    title[0] = 'i';
    j->title = title;
    j->prio = prio;
    j->kind = 2;
    j->due = 9;
    return &j->due;
}
NI void *box_new(int tag)
{
    int *b = malloc(32);
    if (!b)
        return NULL;
    b[0] = tag;
    return b;
}
NI long put_point(int x)
{
    struct point *p = box_new(1);
    p->x = x;
    p->y = x * 2L;
    return p->tag + p->y;
}
NI long put_text(char *s)
{
    struct text *t = box_new(2);
    t->s = s;
    t->n = s[0];
    return t->tag + t->n;
}
int main(int argc, char **argv)
{
    long s = job_wait(argv[0]);
    long c = job_code(argv[0], argc - 2);
    long *due = job_inner(argv[0], argc);
    s += c < 0 ? c : job_due((struct job *)c);
    s += due ? *due : 0;
    printf("%ld\n", s + put_point(argc) + put_text(argv[0]));
    return 0;
}
