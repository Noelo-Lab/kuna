/* gcc 11 -m32 -O0 -fno-pic -no-pie -fcf-protection=none -fno-stack-protector -ffreestanding -nostdlib -static
 * -Wl,--build-id=none,-e,top,--defsym=gd=0x8050000,--defsym=buf=0x8051000 -s. top passes one 8-byte double where take
 * reads two 4-byte words. */
#define NI __attribute__((noinline))
volatile int sink[8];
static NI void take(long long both, int k, int m, char *p) { sink[0] = (int)both; sink[1] = (int)(both >> 32); sink[2] = k; sink[3] = m; sink[4] = (int)p; }
extern double gd;
extern char buf[];
void top(void) { ((void (*)(double, int, int, char *))take)(gd * 2.5, 0x44d, 0x44e, buf); }
