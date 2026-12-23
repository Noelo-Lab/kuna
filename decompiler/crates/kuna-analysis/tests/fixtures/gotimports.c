/* Callers of imports that a -fno-plt build calls through their GOT slots.
   elapsed and ext4 have no declaration kuna knows; fmod and difftime do. */
double elapsed(long a, long b);
double fmod(double x, double y);
double difftime(long a, long b);
void ext4(void *p, long a, int b, long c);

double later(const long *s, const long *r)
{
    if (s[0] == r[0])
        return 0.0;
    return elapsed(s[0], r[0]) + (double)s[1];
}

double scaled_fmod(double x, double y) { return fmod(x, y) * 2.0; }

double minutes(long a, long b) { return difftime(a, b) / 60.0; }

int twice(void *p)
{
    ext4(p, 64, 0, 64);
    return 1;
}
