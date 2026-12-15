/* Fixture for the AArch64 bionic libctypes profile
 * (Rust witnesses bionic_aarch64_* and tests/stages/kuna-libctypes-aarch64.xml).
 *
 * A real AArch64 Android shared object carrying the two bionic markers the
 * family detector keys on: the `.note.android.ident` section and a `.dynstr`
 * that names `libc.so` (plus `libdl.so`). It exercises two layouts that
 * differ in applicability:
 *
 *   - bionic_ai_walk: getaddrinfo's `struct addrinfo`. The width (48) is
 *     portable but bionic orders the trailing pointers ai_canonname@0x18 then
 *     ai_addr@0x20, opposite glibc/musl; the bionic overlay names them.
 *   - bionic_msg_recv: recvmsg's `struct msghdr`/`iovec`, fixed by the Linux
 *     UAPI and named on every LP64 target.
 *
 * Reproduce with the Android NDK (verified with NDK 28.2.13676358):
 *
 *   $NDK/toolchains/llvm/prebuilt/darwin-x86_64/bin/aarch64-linux-android24-clang \
 *       --target=aarch64-linux-android24 -O0 -fPIC -shared \
 *       libctypes_bionic_arm64.c -o libctypes_bionic_arm64.so
 *
 * Built without -g on purpose (like libctypes_glibc_x86_64): no DWARF record
 * competes with the table, so every aggregate is minted by libctypes. -O0 keeps
 * the member reads in the output; the symbols are not stripped so the
 * functions are loadable by name.
 */

#include <netdb.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <stddef.h>

int libctypes_bionic_probe(int x) {
    return x + 1;
}

int bionic_ai_walk(const char *host) {
    struct addrinfo hints;
    struct addrinfo *res = NULL;
    struct addrinfo *p;
    int n = 0;
    int family;

    hints.ai_flags = 0;
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_protocol = 0;

    if (getaddrinfo(host, "443", &hints, &res) != 0)
        return -1;

    family = res->ai_addr->sa_family;
    if (res->ai_canonname != NULL)
        n += 1;
    for (p = res; p != NULL; p = p->ai_next)
        n += 1;

    freeaddrinfo(res);
    return family + n;
}

long bionic_msg_recv(int fd, void *buf, unsigned long len) {
    struct iovec iov;
    struct msghdr msg;
    char control[64];
    long r;

    iov.iov_base = buf;
    iov.iov_len = len;

    msg.msg_name = NULL;
    msg.msg_namelen = 0;
    msg.msg_iov = &iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control;
    msg.msg_controllen = sizeof(control);
    msg.msg_flags = 0;

    r = recvmsg(fd, &msg, 0);
    return r + (msg.msg_flags & 1);
}
