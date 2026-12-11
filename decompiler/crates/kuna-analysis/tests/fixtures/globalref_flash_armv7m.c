/* `globalref views` Cortex-M fixture: firmware whose constant data the linker
 * script places in the flash `.text` output section, as every Cortex-M
 * startup script does, and a function pointer into that same section.
 *
 * Build (Thumb-only M4, freestanding, -x drops the local symbols):
 *   arm-linux-gnueabihf-gcc -O2 -mcpu=cortex-m4 -mthumb -mfloat-abi=soft \
 *       -nostdlib -ffreestanding -static -T globalref_flash_armv7m.ld -Wl,-x \
 *       -o globalref_flash_armv7m globalref_flash_armv7m.c
 *
 * globalref_flash_armv7m.ld:
 *   ENTRY(_start)
 *   SECTIONS {
 *     . = 0x10000;
 *     .text : { *(.text*) *(.rodata*) }
 *     . = ALIGN(0x1000) + 0x10000;
 *     .data : { *(.data*) }
 *     .bss : { *(.bss*) *(COMMON) }
 *   }
 *
 * It runs under `qemu-arm -cpu cortex-m4` (Linux system calls through svc).
 */
#define KEEP __attribute__((noinline, noipa))

__attribute__((naked, noinline)) static long sys3(long n, long a, long b, long c)
{
    __asm__ volatile("push {r7}\n mov r7, r0\n mov r0, r1\n mov r1, r2\n mov r2, r3\n svc 0\n pop {r7}\n bx lr\n");
}

struct cfg {
    int rate;
    short gain;
    unsigned char mode;
    char tag[5];
};

static const unsigned char key[16] = {0x80, 0x01, 0xff, 0x7e, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0, 0xaa, 0x55};
static const struct cfg defaults = {115200, -7, 3, "abcd"};
static struct cfg cur;
static void *slot;

KEEP unsigned mix(const unsigned char *p, int n)
{
    unsigned h = 7;
    for (int i = 0; i < n; i++)
        h = h * 31 + p[i];
    return h;
}

KEEP void load(struct cfg *dst, const struct cfg *src)
{
    *dst = *src;
}

KEEP void handler(void)
{
    cur.mode++;
}

KEEP void reg(void *f)
{
    slot = f;
}

KEEP unsigned f_key(int n)
{
    return mix(key, n) ^ mix(key + 4, 4);
}

KEEP int f_load(void)
{
    load(&cur, &defaults);
    return cur.rate / 100 + cur.gain + cur.mode + cur.tag[1];
}

KEEP int f_reg(void)
{
    reg((void *)handler);
    ((void (*)(void))slot)();
    return cur.mode;
}

int main(void)
{
    return (f_key(16) & 0x7f) + f_load() + f_reg();
}

void _start(void)
{
    sys3(1, main(), 0, 0);
    for (;;)
        ;
}
