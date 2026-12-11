/* Fixture for two handoffs `libctypes glibc` used to get wrong
 * (tests/stages/kuna-libctypes.xml and kuna-cli's `decompile_project_cli.rs`).
 *
 * Built: gcc -O2 -o libctypes_handoff_x86_64 libctypes_handoff_x86_64.c
 *        (no `-g`, so every aggregate is MINTED by the table)
 *
 *   - `touch` gives a `struct stat` that `fstat` fills and the `timespec`
 *     pair it builds for `set_times`, a function of the program, one frame
 *     slot (tar's `set_stat` and gnulib's `fdutimensat`). Nothing types
 *     `set_times`'s parameter, so no call claimed the slot, and the times
 *     were stored into `buf.st_dev` and `buf.st_ino`;
 *   - `get_one` hands its stream to `next_char`, which passes it to `getc`,
 *     and inlines `ferror_unlocked`, a one-byte test of `_flags` (coreutils
 *     `join`'s `get_line` and `readlinebuffer_delim`). The byte read inside
 *     the `int` member refused the `FILE *` vote, so the stream stayed
 *     `unsigned char *` and the call to `next_char` did not compile against
 *     the export's header.
 *
 * `noinline` keeps each one out of its caller, so each one is a function the
 * stage script can load by name out of `.symtab`.
 */
#define _GNU_SOURCE
#include <stdio.h>
#include <sys/stat.h>
#include <time.h>

__attribute__((noinline)) int set_times(int fd, const struct timespec *ts)
{
    return futimens(fd, ts);
}

__attribute__((noinline)) int touch(int fd, long when, int which)
{
    if (which) {
        struct stat st;
        if (fstat(fd, &st) != 0)
            return -1;
        return (int)st.st_nlink;
    }
    struct timespec ts[2];
    ts[0].tv_sec = when;
    ts[0].tv_nsec = 0;
    ts[1].tv_sec = when + 1;
    ts[1].tv_nsec = 0;
    return set_times(fd, ts);
}

__attribute__((noinline)) int next_char(FILE *f)
{
    return getc(f);
}

__attribute__((noinline)) int get_one(FILE *f)
{
    int c = next_char(f);
    if (c == EOF && ferror_unlocked(f))
        return -2;
    return c;
}

int main(int argc, char **argv)
{
    return touch(argc, (long)argv, argc > 1) + get_one(stdin);
}
