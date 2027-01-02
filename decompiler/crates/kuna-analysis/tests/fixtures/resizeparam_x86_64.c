/* A parameter kept on the stack, whose slot the debug information names as the parameter is.
 *
 * gcc -O0 -g -fdebug-prefix-map=/w=. -fno-stack-protector -fcf-protection=none -fno-pic
 *     -fno-asynchronous-unwind-tables -nostdlib -static -Wl,-Ttext=0x401000 -Wl,-e,count
 *     -Wl,--build-id=none -o resizeparam_x86_64 resizeparam_x86_64.c
 */
__attribute__((noinline)) int put(int c) { return c * 5; }

int count(int n)
{
    int i;
    for (i = 0; i < 4; i++)
        if (n > i)
            n -= put(n);
    return n;
}
