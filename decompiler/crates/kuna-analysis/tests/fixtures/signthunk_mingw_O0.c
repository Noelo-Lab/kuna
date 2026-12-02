/* A double a function negates or takes the magnitude of after calling an
   import through a thunk nothing declares (mingw -O0: movq of the 8-byte
   mask, then xorpd/andpd). Reproducible:
   x86_64-w64-mingw32-gcc (GCC 15.2.0) -O0 -fno-asynchronous-unwind-tables
     -shared -nostdlib -s -Wl,--entry=0 -Wl,--no-insert-timestamp
     -Wl,--image-base=0x180000000 signthunk_mingw_O0.c -lmsvcrt
     -o signthunk_mingw_O0.dll */
#include <math.h>
double absin(double x) { return fabs(sin(x)); }
double negcos(double x) { return -cos(x); }
