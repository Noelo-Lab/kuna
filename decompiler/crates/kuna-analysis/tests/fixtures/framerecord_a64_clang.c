extern void fill(void *, int *);
extern int state;
extern void *shared;

int pick(void)
{
    int n = 0;
    fill(shared, &n);
    if (n == 0)
        return 0;
    if (state == 0)
        return 0;
    fill(shared, &n);
    return n;
}
