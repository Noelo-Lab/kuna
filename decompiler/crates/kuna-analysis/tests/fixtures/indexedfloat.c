struct S { int n; float v[8]; };
float at(float *p, unsigned i) { return p[i]; }
double atd(double *p, unsigned i) { return p[i]; }
float mem(struct S *s, unsigned i) { return s->v[i]; }
unsigned iat(unsigned *p, unsigned i) { return p[i]; }
union U { unsigned u; float f; };
unsigned upun2(union U *p, unsigned i) { return p[i].u; }
