/* A structure of an integer and a floating-point field, and one of a float
 * and an int, passed to functions that store their fields. */
struct LD { long a; double b; };
struct FI { float a; int b; };
long gl;
double gd;
float gf;
int gi;
void put_ld(struct LD s) { gl = s.a; gd = s.b; }
void put_fi(struct FI s) { gf = s.a; gi = s.b; }
void _start(void) {}
