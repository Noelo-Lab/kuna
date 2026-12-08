#define _GNU_SOURCE
#include <errno.h>
#include <math.h>
#include <time.h>

double scaled_fmod(double a, double b) { return fmod(a, b) + 1.0; }
double decibels(double a) { return log10(a) * 20.0; }
float scaled_fmodf(float a, float b) { return fmodf(a, b) + 1.0f; }
long nearest(double a) { return lround(a) + 1; }
double mantissa(double a, int *e) { return frexp(a, e) * 2.0; }
void polar(double a, double *s, double *c) { sincos(a, s, c); }
double minutes(time_t a, time_t b) { return difftime(a, b) / 60.0; }
extern double (*rescale)(double);
extern void overflowed(double);
double grown(double a)
{
  errno = 0;
  double r = exp(a);
  if (errno == ERANGE)
    overflowed(a);
  return rescale(r);
}
double raised(double a, double b)
{
  errno = 0;
  double r = pow(a, b);
  if (errno == ERANGE)
    overflowed(a);
  return rescale(r);
}
