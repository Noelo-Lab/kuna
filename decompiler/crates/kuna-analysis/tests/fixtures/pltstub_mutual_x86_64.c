/* gcc -O0 -fPIC -shared -nostdlib -ffreestanding -fcf-protection=none -Wl,--build-id=none -s -o pltstub_mutual_x86_64.so pltstub_mutual_x86_64.c
 *
 * `down` and `up` call each other through their PLT stubs, so one of them is
 * decompiled before the other has stated its prototype. -O0 moves the `double`
 * each passes and returns through %rax. */
double total;
double down(int n, double x);

double up(int n, double x) {
    total += x;
    return n ? down(n - 1, x * 2) + 1 : x;
}

double down(int n, double x) {
    total -= x;
    return n ? up(n - 1, x / 3) - 1 : -x;
}
