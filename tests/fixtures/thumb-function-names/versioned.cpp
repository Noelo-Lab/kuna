namespace lib {
__attribute__((noinline)) int scale(int v, int k) { return v * k + 7; }
__attribute__((noinline)) int scale_old(int v, int k) { return v * k + 5; }
}
__asm__(".symver _ZN3lib9scale_oldEii, _ZN3lib5shiftEii@V1");
__asm__(".symver _ZN3lib5scaleEii, _ZN3lib5scaleEii@@@V2");

extern "C" int ver_entry(int v) { return lib::scale(v, 3) + lib::scale_old(v, 1); }
