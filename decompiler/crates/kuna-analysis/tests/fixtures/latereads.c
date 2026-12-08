#include <math.h>
extern double fetch(const char *);
extern void use2(double, double);
double twice(double a) { double r = sin(a); use2(r, r); return a + r; }
double second(double a, double b) { double r = tan(a); use2(b, r); return r; }
double reloaded(double x, const char *s) { double v = fetch(s); use2(x, v); return v + x; }
