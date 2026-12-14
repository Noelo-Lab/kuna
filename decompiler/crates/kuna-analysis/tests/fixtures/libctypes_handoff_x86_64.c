/* Fixture for handoffs `libctypes glibc` used to get wrong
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
 *   - `stamp_utimes` gives the `struct stat` that `stat` fills and the
 *     `timeval` pair it builds for `utimes` one slot (dpkg's `tarobject`).
 *     Nothing else in the image names `timeval`, so the pair `utimes` takes
 *     claimed nothing and the times were stored into `buf.st_dev`;
 *   - `send_pair` and `check_longs` give `fstat`'s `struct stat` and a pair of
 *     words one slot: `write` takes the pair as a declared `void *`, and
 *     `use_longs`, which reads two words, as a struct of its own. Neither
 *     claimed the slot, and the words were stored into `buf.st_dev` and
 *     `buf.st_ino`;
 *   - `next_day` fills a `struct tm`, hands it to `mktime` and then to
 *     `zone_of`, which states it as a struct of its own (gnulib's `mktime_z`
 *     and `save_abbr`). The record is the same object throughout and keeps
 *     its members.
 *
 * `noinline` keeps each one out of its caller, so each one is a function the
 * stage script can load by name out of `.symtab`.
 */
#define _GNU_SOURCE
#include <stdio.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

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

__attribute__((noinline)) int stamp_utimes(const char *path, const char *ref, long when)
{
    {
        struct stat st;
        if (stat(ref, &st) != 0)
            return -4;
        if (st.st_uid != 0)
            return (int)st.st_gid;
    }
    struct timeval tv[2];
    tv[0].tv_sec = when;
    tv[0].tv_usec = 0;
    tv[1].tv_sec = when + 1;
    tv[1].tv_usec = 0;
    return utimes(path, tv);
}

__attribute__((noinline)) int send_pair(int fd, long when, int which)
{
    if (which) {
        struct stat st;
        if (fstat(fd, &st) != 0)
            return -1;
        return (int)st.st_nlink;
    }
    long pair[2];
    pair[0] = when;
    pair[1] = when + 1;
    return (int)write(fd, pair, sizeof pair);
}

__attribute__((noinline)) long use_longs(const long *p)
{
    return p[0] ^ p[1];
}

__attribute__((noinline)) long check_longs(int fd, long when, int which)
{
    if (which) {
        struct stat st;
        if (fstat(fd, &st) != 0)
            return -1;
        return (long)st.st_nlink;
    }
    long v[2];
    v[0] = when;
    v[1] = when * 5;
    return use_longs(v);
}

__attribute__((noinline)) long zone_of(struct tm *tm)
{
    return tm->tm_isdst ? (long)tm->tm_zone : tm->tm_gmtoff;
}

__attribute__((noinline)) long next_day(int mday, int mon, int year, int isdst)
{
    struct tm tm;
    tm.tm_sec = 0;
    tm.tm_min = 0;
    tm.tm_hour = 12;
    tm.tm_mday = mday + 1;
    tm.tm_mon = mon;
    tm.tm_year = year;
    tm.tm_isdst = isdst;
    time_t t = mktime(&tm);
    if (tm.tm_yday < 0)
        return t;
    return t + zone_of(&tm);
}

int main(int argc, char **argv)
{
    return touch(argc, (long)argv, argc > 1) + get_one(stdin) + stamp_utimes(argv[0], argv[0], argc)
        + send_pair(argc, (long)argv, argc > 2) + (int)check_longs(argc, (long)argv, argc > 3)
        + (int)next_day(argc, 1, 100, 0);
}
