/* Fixture for the frame-slot rules of `libctypes glibc`
 * (tests/stages/kuna-libctypes.xml, passes 17 and 18, and kuna-cli's
 * `decompile_project_cli.rs`).
 *
 * Built: gcc -O0 -o libctypes_slots_x86_64 libctypes_slots_x86_64.c
 *        (no `-g`, so every aggregate is MINTED by the table)
 *
 *   - `small_mask` hands `select` a one-word mask cast to `fd_set *`. The
 *     128-byte record cannot sit 0x18 bytes below the return address, and
 *     typing the slot's address `fd_set *` used to leave the slot without a
 *     symbol, so the argument printed as an undeclared `&Stackffffffffffffffe8`;
 *   - `child` reuses the frame of a `struct stat` for an array of `char *`
 *     (`getenv` and `strdup` results, typed by their prototypes). Every
 *     pointer lines up with an 8-byte integer member, and the laid-out record
 *     used to take the whole slot, so the pointers were stored into
 *     `buf.st_dev` and `buf.st_ino` and `show` was handed `&buf`;
 *   - `pace` is built with `optimize("O2")`, so gcc puts its `struct pollfd`
 *     and its `double` in one frame word: the record is written as one 8-byte
 *     constant and handed to `poll`, the double is filled by `parse_interval`
 *     and read back whole (coreutils `tail`'s `check_output_alive` and
 *     `sleep_interval`). Every value in the word used to take the type
 *     `pollfd`, and the double was read as a union pun of the record;
 *   - `kind` (also `O2`) keeps a `struct utsname` and a `struct stat` in
 *     disjoint scopes, and gcc gives both one frame slot (kmod `do_modinfo`).
 *     The laid-out `utsname` used to take the slot, so `st_mode` was read
 *     through its `sysname` member;
 *   - `dev_size` (also `O2`) does the same with a `struct stat64` it hands
 *     `my_fstat`, a function of the program (e2fsck `ext2fs_get_device_size2`
 *     and `ext2fs_fstat`). A whole-binary export declares `my_fstat` with
 *     `struct stat64 *`, and the call has to compile against that;
 *   - `redirect_to` (also `O2`) gives a `struct stat64` and the `int[2]` it
 *     hands `pipe` one slot (dash `redirect`). The record used to take the
 *     slot, so the descriptors were read as `((int *)&buf.st_dev)[1]`;
 *   - `stamp` (also `O2`) gives a `struct stat` and the `timespec` pair it
 *     hands `utimensat` one slot (coreutils `install`'s
 *     `install_file_in_file`). The record kept the slot, so the times were
 *     stored into `buf.st_dev` and `buf.st_ino`;
 *   - `journal` (also `O2`) gives a `struct stat` and an inode of its own one
 *     slot (e2fsck `ext2fs_add_journal_inode3`). The record kept the slot, so
 *     the inode's words were written into the halves of `st_dev` and `st_ino`.
 *
 * `noinline` keeps both out of `main`, so each one is a function the stage
 * script can load by name out of `.symtab`.
 */
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <fcntl.h>
#include <poll.h>
#include <sys/select.h>
#include <sys/stat.h>
#include <sys/utsname.h>
#include <time.h>
#include <unistd.h>

__attribute__((noinline)) void sink(long v)
{
    __asm__ volatile("" : : "r"(v));
}

__attribute__((noinline)) int small_mask(int rfd, long k)
{
    unsigned long mask[1];
    long after = k * 3;
    long before = k + 1;
    mask[0] = 1UL << rfd;
    struct timeval tv = {0, 0};
    sink(after);
    sink(before);
    int n = select(rfd + 1, (fd_set *)mask, NULL, NULL, &tv);
    return n * 100 + (int)(mask[0] >> rfd & 1) + (int)(after - before);
}

__attribute__((noinline)) int show(char **v)
{
    int n = 0;
    for (; *v; v++)
        n += printf("[%s]", *v);
    printf("\n");
    return n;
}

__attribute__((noinline)) int child(const char *cmd, int login)
{
    if (login) {
        struct stat st;
        if (stat("/etc/passwd", &st) == 0 && (st.st_mode & S_IFMT) == S_IFREG)
            printf("reg %d\n", (int)(st.st_nlink > 0));
    }
    char *argv[6];
    int i = 0;
    argv[i++] = getenv("SHELL");
    if (cmd) {
        argv[i++] = getenv("FLAG");
        argv[i++] = strdup(cmd);
    }
    argv[i] = NULL;
    return show(argv);
}

__attribute__((noinline)) int parse_interval(const char *s, double *out)
{
    *out = strtod(s, NULL);
    return *out > 0;
}

__attribute__((noinline, optimize("O2"))) long pace(int fd, const char *arg)
{
    long r = 0;
    if (fd >= 0) {
        struct pollfd pfd;
        pfd.fd = STDOUT_FILENO;
        pfd.events = POLLOUT;
        pfd.revents = 0;
        r = poll(&pfd, 1, fd) * 10 + (pfd.revents & POLLOUT);
    } else {
        double interval;
        if (!parse_interval(arg, &interval) || interval < 0.5)
            interval = 0.5;
        r = (long)(interval * 4);
    }
    return r;
}

__attribute__((noinline, optimize("O2"))) int kind(const char *path, int which)
{
    if (which) {
        struct utsname u;
        if (uname(&u) != 0)
            return -1;
        return (int)strlen(u.machine);
    }
    struct stat st;
    if (stat(path, &st) != 0)
        return -1;
    return (st.st_mode & S_IFMT) == S_IFREG ? (int)st.st_nlink : 0;
}

__attribute__((noinline)) int my_fstat(int fd, struct stat64 *st)
{
    return fstat64(fd, st);
}

__attribute__((noinline, optimize("O2"))) long dev_size(int fd)
{
    {
        struct utsname u;
        if (uname(&u) == 0 && u.release[0] == '2' && u.release[1] == '.')
            return -2;
    }
    struct stat64 st;
    if (my_fstat(fd, &st) == 0 && S_ISREG(st.st_mode))
        return st.st_size;
    return -1;
}

__attribute__((noinline, optimize("O2"))) int redirect_to(const char *path, const char *s, int len)
{
    if (path) {
        struct stat64 st;
        if (stat64(path, &st) != 0)
            return -3;
        return S_ISREG(st.st_mode) ? -2 : (int)st.st_nlink;
    }
    int fds[2];
    if (pipe(fds) < 0)
        return -3;
    if (write(fds[1], s, len) != len)
        return -3;
    close(fds[1]);
    return fds[0];
}

__attribute__((noinline, optimize("O2"))) int stamp(const char *from, const char *to, long when)
{
    {
        struct stat st;
        if (stat(to, &st) != 0)
            return -4;
        if (st.st_uid != 0)
            return (int)st.st_gid;
    }
    struct timespec ts[2];
    ts[0].tv_sec = when;
    ts[0].tv_nsec = 0;
    ts[1].tv_sec = when + 1;
    ts[1].tv_nsec = 0;
    return utimensat(AT_FDCWD, from, ts, 0);
}

struct inode {
    unsigned short mode;
    unsigned short uid;
    unsigned int size;
    unsigned int atime;
    unsigned int ctime;
    unsigned int block[28];
};

__attribute__((noinline)) int write_inode(struct inode *ino)
{
    sink(ino->size + ino->atime + ino->ctime);
    return ino->mode + ino->uid;
}

__attribute__((noinline, optimize("O2"))) int journal(const char *path, int which)
{
    {
        struct inode ino;
        if (!which) {
            ino.mode = 0x8180;
            ino.uid = 7;
            ino.size = (unsigned int)strlen(path);
            ino.atime = ino.ctime = (unsigned int)time(NULL);
            memset(ino.block, 0, sizeof ino.block);
            return write_inode(&ino);
        }
    }
    struct stat st;
    if (stat(path, &st) != 0)
        return -5;
    return (int)st.st_nlink;
}

int main(int argc, char **argv)
{
    int fds[2];
    if (pipe(fds) != 0)
        return 1;
    if (write(fds[1], "x", 1) != 1)
        return 1;
    printf("%d %d\n", small_mask(fds[0], 5), small_mask(fds[1], 2));
    printf("%d %d\n", child(argc > 1 ? argv[1] : NULL, 1), child("ls", 0));
    printf("%ld %ld\n", pace(fds[0], NULL), pace(-1, argc > 1 ? argv[1] : "0.25"));
    printf("%d %d %ld\n", kind("/etc/passwd", 0), kind(NULL, argc), dev_size(fds[0]));
    printf("%d %d\n", redirect_to("/etc/passwd", NULL, 0), redirect_to(NULL, "x", 1));
    printf("%d %d %d\n", stamp("/nonexistent", "/nonexistent", 5), journal("/etc", 1), journal("x", 0) > 0);
    return 0;
}
