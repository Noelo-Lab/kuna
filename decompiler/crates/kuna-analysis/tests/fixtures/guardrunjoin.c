/* glibc acoshf-shaped float function whose tail call reads the 8-byte XMM0_Qa while heritage
   splits the register (its own movd and the addss write the low lane apart from the input).
   gcc 11.4 (Ubuntu 22.04): gcc-11 -O2 -fno-math-errno -c -o guardrunjoin_x86_64_gcc_O2.o guardrunjoin.c */
#include <string.h>
float lg(float);
float lg2(float);
float ach(float x) {
  unsigned u; memcpy(&u, &x, 4);
  if ((int)u <= 0x3f7fffff) return (x - x) / (x - x);
  if ((int)u > 0x4d7fffff) return (int)u > 0x7f7fffff ? x + x : lg2(x) + 0.69314718f;
  if (u == 0x3f800000) return 0.0f;
  float t = x - 1.0f;
  if ((int)u <= 0x40000000) return lg(t + __builtin_sqrtf(2.0f * t + t * t));
  return lg2(2.0f * x - 1.0f / (x + __builtin_sqrtf(x * x - 1.0f)));
}
