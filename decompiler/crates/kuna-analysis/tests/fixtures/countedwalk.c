/* Fixture for `countedwalk` (p6_variables/kuna_countedwalk.rs): ChaCha20
 * (RFC 7539) with its 64-byte keystream block on the stack.
 *
 *   chacha20_xor  each block is the sixteen words `core` stores to the stack;
 *                 the output XORs min(len, 64) bytes of it, which clang splits
 *                 into a 32-byte vector path over the block's two halves, an
 *                 8-byte loop and a byte loop. The two loops walk the block with
 *                 post-indexed loads from `sp + 0x40` plus a masked start, and
 *                 a counter stepped towards zero ends each one.
 *
 * Built with the Android NDK r29 clang 21.0.0 and its ld.lld:
 *   clang --target=aarch64-linux-android21 -O2 -fPIC -fno-asynchronous-unwind-tables \
 *     -c countedwalk.c -o c.o
 *   ld.lld -shared -z max-page-size=0x1000 --build-id=none c.o -o countedwalk_aarch64.so
 */
#include <stddef.h>
#include <stdint.h>
#include <string.h>

typedef union {
    uint32_t u[16];
    uint8_t c[64];
} block_t;

#define ROTL(v, n) (((v) << (n)) | ((v) >> (32 - (n))))
#define QR(a, b, c, d) (                         \
    x[a] += x[b], x[d] = ROTL(x[d] ^ x[a], 16), \
    x[c] += x[d], x[b] = ROTL(x[b] ^ x[c], 12), \
    x[a] += x[b], x[d] = ROTL(x[d] ^ x[a], 8),  \
    x[c] += x[d], x[b] = ROTL(x[b] ^ x[c], 7))

static void core(block_t *out, const uint32_t in[16])
{
    uint32_t x[16];
    memcpy(x, in, sizeof(x));
    for (int i = 20; i > 0; i -= 2) {
        QR(0, 4, 8, 12); QR(1, 5, 9, 13); QR(2, 6, 10, 14); QR(3, 7, 11, 15);
        QR(0, 5, 10, 15); QR(1, 6, 11, 12); QR(2, 7, 8, 13); QR(3, 4, 9, 14);
    }
    for (int i = 0; i < 16; i++)
        out->u[i] = x[i] + in[i];
}

void chacha20_xor(unsigned char *out, const unsigned char *in, size_t len,
                  const uint32_t key[8], const uint32_t counter[4])
{
    uint32_t state[16] = {0x61707865, 0x3320646e, 0x79622d32, 0x6b206574};
    block_t buf;
    for (int i = 0; i < 8; i++)
        state[4 + i] = key[i];
    for (int i = 0; i < 4; i++)
        state[12 + i] = counter[i];
    while (len > 0) {
        size_t todo = len < sizeof(buf) ? len : sizeof(buf);
        core(&buf, state);
        for (size_t i = 0; i < todo; i++)
            out[i] = in[i] ^ buf.c[i];
        out += todo;
        in += todo;
        len -= todo;
        state[12]++;
    }
}
