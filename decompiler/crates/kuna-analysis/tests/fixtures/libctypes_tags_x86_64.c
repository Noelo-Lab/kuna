/* Fixture for the libc records named like libc functions, and for a `void *`
 * member read through a sized pointer (tests/stages/kuna-libctypes.xml passes
 * 20 and 21, and the kuna-cli project round trip
 * `a_libc_record_named_like_a_function_compiles_beside_the_call`).
 *
 * Built: gcc -g -O1 -fdebug-prefix-map=$PWD=. -o libctypes_tags_x86_64 libctypes_tags_x86_64.c
 *        (gcc 11.4; the map keeps the build directory out of the DWARF)
 *
 *   - `file_size`, `free_bytes` and `free_bytes64` hand `stat64`, `statvfs`
 *     and `statvfs64` a record of the same name as the function, and
 *     `install` does the same with `sigaction`: each body has to declare the
 *     record and call the function in one translation unit;
 *   - `ctl_len` stores through and reads through `msghdr::msg_control`, a
 *     `void *` member, at the width of the control buffer's first word.
 */
#define _GNU_SOURCE
#include <signal.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/uio.h>

__attribute__((noinline)) long file_size(const char *path)
{
    struct stat64 st;
    if (stat64(path, &st))
        return 0;
    return st.st_size;
}

__attribute__((noinline)) unsigned long free_bytes(const char *path)
{
    struct statvfs v;
    if (statvfs(path, &v))
        return 0;
    return v.f_bavail * v.f_frsize;
}

__attribute__((noinline)) unsigned long free_bytes64(const char *path)
{
    struct statvfs64 v;
    if (statvfs64(path, &v))
        return 0;
    return v.f_bavail * v.f_frsize;
}

__attribute__((noinline)) int install(int sig, void (*handler)(int))
{
    struct sigaction act;
    memset(&act, 0, sizeof act);
    act.sa_handler = handler;
    act.sa_flags = SA_RESTART;
    sigemptyset(&act.sa_mask);
    return sigaction(sig, &act, NULL);
}

__attribute__((noinline)) long ctl_len(int fd, unsigned long *ctl, int rounds)
{
    char data[16];
    long total = 0;
    struct iovec iov = { data, sizeof data };
    struct msghdr m;
    memset(&m, 0, sizeof m);
    m.msg_iov = &iov;
    m.msg_iovlen = 1;
    m.msg_control = ctl;
    for (int i = 0; i < rounds; i++) {
        m.msg_controllen = i * 4L + 16;
        *(unsigned long *)m.msg_control = m.msg_controllen;
        if (recvmsg(fd, &m, 0) <= 0)
            break;
        total += (long)((*(unsigned long *)m.msg_control - 16) >> 2);
    }
    return total;
}

int main(int argc, char **argv)
{
    unsigned long ctl[4];
    return (int)(file_size(argv[0]) + free_bytes("/") + free_bytes64("/") + install(1, 0) + ctl_len(argc, ctl, argc));
}
