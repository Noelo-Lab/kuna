/* Fixture for slots a libc record shares with another object
 * (tests/stages/kuna-libcslot.xml and kuna-cli's `decompile_project_cli.rs`).
 *
 * Built: gcc -O2 -o libctypes_shared_x86_64 libctypes_shared_x86_64.c
 *        (no `-g`, so every aggregate is MINTED by the table)
 *
 * In each `if (which)` function `fstat` or `stat` fills a `struct stat` on one branch,
 * and the other branch puts another object in the same frame slot. The
 * record keeps the slot only where a call that takes it by name ties every
 * access to it:
 *
 *   - `from_heap`, `from_read` and `from_helper` fill a pair of words with
 *     `memcpy`, `read` and a function of the program, then read it;
 *   - `via_join`, `via_request` and `via_index` build the pair and hand it
 *     on through a pointer a branch picks, a struct member, and a variable
 *     element; `local_only` reads it at a variable element, with no call;
 *   - `make_dirs` shares `stat`'s record with an `int[2]` that
 *     `open_pair`, a function of the program, fills (gnulib's
 *     `make_dir_parents`, `savewd_chdir` and `open_result`);
 *   - `member_out` and `times_out` hand a member of a genuine record on, to
 *     a function of the program and to `utimensat`, and keep the record.
 *
 * `noipa` keeps each one out of its caller, so each one is a function the
 * stage script can load by name out of `.symtab`.
 */
#define _GNU_SOURCE
#include <fcntl.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

struct req { long *buf; long n; };
long sink_l;
long gbuf[4];
int sink_fd;

__attribute__((noipa)) long show_ts(struct timespec *t) { return t->tv_sec * 1000 + t->tv_nsec; }
__attribute__((noipa)) long use_longs(long *p) { return p[0] ^ p[1]; }
__attribute__((noipa)) void fill2(long *p) { p[0] = sink_l; p[1] = sink_l * 3; }
__attribute__((noipa)) long submit(struct req *r) { return r->buf[0] + r->buf[1] + r->n; }
__attribute__((noipa)) int open_pair(int dirfd, const char *dir, int *fds)
{
    fds[0] = openat(dirfd, dir, O_RDONLY);
    fds[1] = fds[0] < 0 ? -1 : 0;
    return fds[0] < 0;
}
__attribute__((noipa)) int own_dir(int fd, const char *dir, int mode) { return fchmod(fd, mode) + (dir[0] == 0); }

__attribute__((noipa)) long from_heap(int fd, const long *src, int which, size_t n)
{
    if (which) { struct stat st; if (fstat(fd, &st) != 0) return -1; return (long)st.st_nlink; }
    long pair[2]; memcpy(pair, src, n);
    return use_longs(pair) + pair[0];
}

__attribute__((noipa)) long from_read(int fd, int which)
{
    if (which) { struct stat st; if (fstat(fd, &st) != 0) return -1; return (long)st.st_nlink; }
    long pair[2]; if (read(fd, pair, sizeof pair) != 16) return -1;
    return pair[0] - pair[1];
}

__attribute__((noipa)) long from_helper(int fd, int which)
{
    if (which) { struct stat st; if (fstat(fd, &st) != 0) return -1; return (long)st.st_nlink; }
    long v[2]; fill2(v);
    return v[0] * v[1];
}

__attribute__((noipa)) long via_join(int fd, long when, int which, int sel)
{
    if (which) { struct stat st; if (fstat(fd, &st) != 0) return -1; return (long)st.st_nlink; }
    long pair[2]; pair[0] = when; pair[1] = when + 1;
    long *q = sel ? pair : gbuf;
    return use_longs(q);
}

__attribute__((noipa)) long via_request(int fd, long when, int which)
{
    if (which) { struct stat st; if (fstat(fd, &st) != 0) return -1; return (long)st.st_nlink; }
    long pair[2]; struct req r;
    pair[0] = when; pair[1] = when + 1; r.buf = pair; r.n = 2;
    return submit(&r);
}

__attribute__((noipa)) long via_index(int fd, long when, int which, int i)
{
    if (which) { struct stat st; if (fstat(fd, &st) != 0) return -1; return (long)st.st_nlink; }
    long pair[3]; pair[0] = when; pair[1] = when + 1; pair[2] = when + 2;
    return use_longs(&pair[i & 1]);
}

__attribute__((noipa)) long local_only(int fd, long when, int which, int i)
{
    if (which) { struct stat st; if (fstat(fd, &st) != 0) return -1; return (long)st.st_nlink; }
    volatile long v[2]; v[0] = when; v[1] = when * 3;
    return v[i & 1];
}

__attribute__((noipa)) int make_dirs(int dirfd, const char *dir, int mode, int preserve)
{
    if (preserve) {
        struct stat st;
        if (stat(dir, &st) != 0)
            return -1;
        return S_ISDIR(st.st_mode) ? 0 : -2;
    }
    int fds[2];
    if (open_pair(dirfd, dir, fds) != 0)
        return -3;
    return own_dir(fds[0], dir, mode);
}

__attribute__((noipa)) long member_out(const char *p)
{
    struct stat st;
    if (stat(p, &st) != 0)
        return -1;
    return show_ts(&st.st_mtim);
}

__attribute__((noipa)) long times_out(const char *src, const char *dst)
{
    struct stat st;
    if (stat(src, &st) != 0)
        return -1;
    return utimensat(AT_FDCWD, dst, &st.st_atim, 0) + st.st_mode;
}

int main(int argc, char **argv)
{
    long src[2] = {argc, argc + 1};
    long r = from_heap(argc, src, argc > 1, 16) + from_read(argc, argc > 2) + from_helper(argc, argc > 3);
    r += via_join(argc, (long)argv, argc > 4, argc & 1) + via_request(argc, (long)argv, argc > 5);
    r += via_index(argc, (long)argv, argc > 6, argc) + local_only(argc, (long)argv, argc > 7, argc);
    r += make_dirs(AT_FDCWD, argv[0], 0755, argc > 8) + member_out(argv[0]) + times_out(argv[0], "/dev/null");
    return (int)r;
}
