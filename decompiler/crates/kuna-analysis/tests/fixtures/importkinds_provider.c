/* The library `importkinds_riscv64_gcc.so` is linked against, which gives its
 * imports their types and versions. Not itself a fixture. */
int counted;
int stepped(int x) { return x + 1; }
int value_v1, value_v2;
__asm__(".symver value_v1,value@V1");
__asm__(".symver value_v2,value@@V2");
