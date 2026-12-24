/* arm-linux-gnueabihf-gcc 12 -O2 -mthumb -march=armv7-a+fp -fPIC -nostdlib -shared -Wl,--build-id=none,-Bsymbolic.
 * set tests with "ite ne; movne r3, #1; moveq r3, #0": one of the two moves always runs. */
#define NI __attribute__((noinline))
struct val { int refs, type; double real; };
extern struct val *make(double);
NI int set(struct val *v, double x) {
    if (!v || v->type != 4 || x != x || __builtin_isinf(x))
        return -1;
    v->real = x;
    return 0;
}
struct val *pack(double *slot) {
    double x = *slot;
    struct val *v = make(0.0);
    if (!v)
        return 0;
    if (set(v, x))
        v->refs = 0;
    return v;
}
