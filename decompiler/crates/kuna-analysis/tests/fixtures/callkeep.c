/* kuna fixture: gcc -O2 keeps a caller's value in EAX (or RDX) across a call
   to a local function it knows never writes it (-fipa-ra).  The callers
   k_mem, k_outer and k_rec each keep the running sum in EAX across a call to
   a void function that writes only memory (w_mem), calls such a function
   (w_outer) or calls itself (w_rec).  The controls write EAX themselves:
   w_quot on every path, w_div on one path, c_wrap through the function it
   calls, and the hand-written a_maybe on one path, so their callers must
   keep reading the result or a value kept elsewhere.  w_sh writes an
   argument register and memory.  k_keep keeps its result in EAX across
   `call w_mem; ret`, which a compiler emits instead of a tail call exactly
   when the caller returns something w_mem does not.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -o callkeep_gcc_O2_x86_64 callkeep.c */
int sink;
int sink2;

__attribute__((noinline)) void w_mem(int v) { sink += v; }

__attribute__((noinline)) void w_quot(int v) { sink2 = sink / v; }

__attribute__((noinline)) void w_div(int v) { if (v) sink = sink / v; }

__attribute__((noinline)) void w_sh(int a, int b) { sink = a << (b & 7); }

__attribute__((noinline)) void w_outer(int v) { w_mem(v); sink2 += v; }

__attribute__((noinline)) void w_rec(int n) { if (n > 0) { w_rec(n - 1); sink += n; } }

__attribute__((noinline)) int c_val(int v) { return v * 7 + 1; }

__attribute__((noinline)) int c_wrap(int v) { int r = c_val(v); sink2 += 1; return r; }

/* returns v + 1 in EAX when v is not zero, and leaves EAX alone otherwise */
int a_maybe(int v);
__asm__(".text\n"
        ".globl a_maybe\n"
        ".type a_maybe, @function\n"
        "a_maybe:\n"
        "\ttest %edi, %edi\n"
        "\tje 1f\n"
        "\tlea 1(%rdi), %eax\n"
        "1:\n"
        "\tret\n"
        ".size a_maybe, .-a_maybe\n");

int k_mem(int *arr, int n)
{
    int acc = 0;
    for (int i = 0; i < n; i++) {
        acc += arr[i];
        if (arr[i] & 1)
            w_mem(arr[i]);
        acc *= 2;
    }
    return acc;
}

int k_quot(int *arr, int n)
{
    int acc = 0;
    for (int i = 0; i < n; i++) {
        acc += arr[i];
        if (arr[i] & 1)
            w_quot(arr[i]);
        acc *= 2;
    }
    return acc;
}

int k_div(int *arr, int n)
{
    int acc = 0;
    for (int i = 0; i < n; i++) {
        acc += arr[i];
        if (arr[i] & 1)
            w_div(arr[i]);
        acc *= 2;
    }
    return acc;
}

int k_sh(int *arr, int n)
{
    int acc = 0;
    for (int i = 0; i < n; i++) {
        acc += arr[i];
        if (arr[i] & 1)
            w_sh(arr[i], i);
        acc *= 2;
    }
    return acc;
}

int k_outer(int *arr, int n)
{
    int acc = 0;
    for (int i = 0; i < n; i++) {
        acc += arr[i];
        if (arr[i] & 1)
            w_outer(arr[i]);
        acc *= 2;
    }
    return acc;
}

int k_rec(int *arr, int n)
{
    int acc = 0;
    for (int i = 0; i < n; i++) {
        acc += arr[i];
        if (arr[i] & 1)
            w_rec(arr[i] & 3);
        acc *= 2;
    }
    return acc;
}

/* the value kept in EAX across `call w_mem; ret` is the result; a tail call
   (`jmp w_mem`) would return w_mem's, which is nothing */
int k_keep(int v)
{
    int r = v * 7 + sink2;
    w_mem(v + 1);
    return r;
}

int k_wrap(int v)
{
    return c_wrap(v) * 3 + sink2;
}

int k_maybe(int v)
{
    int r = v * 5 + sink;
    return a_maybe(v) + r;
}

#ifndef CALLKEEP_NO_MAIN
int main(int argc, char **argv)
{
    int arr[6] = { argc, 3, 4, 5, 8, 9 };
    (void)argv;
    return k_mem(arr, 6) + k_quot(arr, 6) + k_div(arr, 6) + k_sh(arr, 6) + k_outer(arr, 6)
        + k_rec(arr, 6) + k_keep(argc) + k_wrap(argc) + k_maybe(argc);
}
#endif
