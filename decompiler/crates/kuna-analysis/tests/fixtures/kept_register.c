/* gcc knows that `mix` leaves RDX alone and keeps the third argument there. */
static __attribute__((noinline)) unsigned long mix(unsigned long a, unsigned long b) {
  return (a << 5 | a >> 59) + b;
}
unsigned long mix4(unsigned long a, unsigned long b, unsigned long c, unsigned long d) {
  return mix(mix(mix(a, b), c), d);
}
