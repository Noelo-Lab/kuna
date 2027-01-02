/* An array a pointer walks to its end, for a `type` directive that gives it a scalar.
 *
 * i686-linux-gnu-gcc -O2 -g0 -fno-stack-protector -fcf-protection=none -fno-pic
 *     -fno-asynchronous-unwind-tables -nostdlib -static -Wl,-Ttext=0x401000 -Wl,-e,bytesloop
 *     -Wl,--build-id=none -o resizewalk_i386 resizewalk_i386.c
 */
int bytesloop(unsigned long long a)
{
  unsigned long long v = a;
  int s = 0, i;
  for (i = 0; i < 8; i++)
    s = s * 3 + ((unsigned char *)&v)[i];
  return s;
}
