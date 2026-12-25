/* clang --target=aarch64-linux-gnu 14 -O2 -ffreestanding -fPIC -shared -nostdlib -fuse-ld=lld -s. create hands the four
 * floats get returned straight on to make, in front of its own integers. trace's recovered list is the register-save
 * area of a variadic function, and put's double reaches the one conversion its format names. */
#include <stdarg.h>
#define NI __attribute__((noinline))
typedef struct { float x, y, c, s; } T;
typedef struct { T t; int id; } B;
float out[4];
extern int vsnprintf(char *, unsigned long, const char *, va_list);
static NI T get(B *b) { return b->t; }
static NI int make(B *b, int id, T t, const float *def, int type) {
    out[0] = t.x * def[0];
    out[1] = t.y * def[1];
    if (type) out[2] = t.c + t.s;
    b->id = id;
    return type + id;
}
static NI int create(B *b, int id, const float *def, int type) { return make(b, id, get(b), def, type) + 1; }
int circle(B *b, int id, const float *def) { return create(b, id, def, 5) + create(b + 1, 2, def, id); }
static NI void trace(char *o, const char *f, ...) {
    va_list ap;
    va_start(ap, f);
    vsnprintf(o, 200, f, ap);
    va_end(ap);
}
void put(char *o, double *v) { trace(o, "%.16g", v[1]); trace(o, "%s: %.3f", o, v[2]); }
