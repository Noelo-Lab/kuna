/* A function that returns the double its callee left in ST0, and calls itself.
 *   clang -target i386-linux-gnu -mno-sse -fno-pic -O2 -fomit-frame-pointer -ffreestanding \
 *     -fno-asynchronous-unwind-tables -c recursivefloat_i386.c -o recursivefloat_i386.o
 */
struct node { struct node *next; double (*leaf)(void); double value, copy; };

double last(struct node *p)
{
    double r = p->next ? last(p->next) : p->leaf();
    p->copy = p->value;
    return r;
}
void store(struct node *p, double *out) { *out = last(p); }
