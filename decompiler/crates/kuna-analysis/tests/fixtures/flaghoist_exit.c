/* kuna `flaghoist` negative fixture: a goto out of the last else carries the
   flag's value from before the chain, so the flag must not be hoisted.
   Built with gcc -O1 -fno-crossjumping -fno-inline -fno-stack-protector
   -fcf-protection=none -o flaghoist_exit_gcc_O1_x86_64 flaghoist_exit.c  */
int calls;

__attribute__((noinline)) int t(int x)
{
    calls++;
    return x > 3;
}

__attribute__((noinline)) void s(int x)
{
    calls += x;
}

__attribute__((noinline)) int leave(int *p, int *q, int x)
{
    int v = x;
    s(1);
    if (p[0] == 1 && q[0] == 0) {
        if (t(3)) goto out;
        s(2);
        v = 1;
    } else
        v = 0;
    s(v);
out:
    s(v);
    s(v + 1);
    s(calls);
    s(v * 5);
    return calls + v;
}

int main(void)
{
    int p[1] = {1}, q[1] = {0};
    return leave(p, q, 42) & 0xff;
}
