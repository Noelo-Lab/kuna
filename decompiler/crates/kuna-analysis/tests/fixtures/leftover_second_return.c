/* `five` leaves the second return register alone. `use` reads it after the call, where it
   still holds what `scramble` left there. */
__attribute__((noinline)) int five(int x) { return x * 5; }
__attribute__((noinline)) int scramble(int x) {
  register int second __asm__("edx") = x ^ 0x1234;
  __asm__ volatile("" : "+r"(second));
  return x - 7;
}
int use(int x) {
  int a = scramble(x), b = five(a);
  register int second __asm__("edx");
  __asm__ volatile("" : "=r"(second));
  return b ^ second;
}
