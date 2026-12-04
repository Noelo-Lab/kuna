/* Fixture for the third round of `libctypes glibc` layouts
 * (tests/stages/kuna-libctypes.xml, passes 15 and 16).
 *
 * Built: gcc -O1 -o libctypes_layouts_x86_64 libctypes_layouts_x86_64.c
 *        (no `-g`, so every aggregate is MINTED by the table)
 *
 *   - `count_ai` walks a `getaddrinfo` result list: `ai_next` points at the
 *     record it sits in, and the hints record is a frame object;
 *   - `install` fills a `struct sigaction` and hands `&act.sa_mask` to
 *     `sigemptyset`, the call that used to split the frame object at offset 8;
 *   - `readable` polls one `struct pollfd`;
 *   - `machine_len` reads one member of a `struct utsname`;
 *   - `alpha_count` reads the `__ctype_b_loc` class table.
 */
#define _GNU_SOURCE
#include <ctype.h>
#include <netdb.h>
#include <poll.h>
#include <signal.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/utsname.h>

__attribute__((noinline)) int count_ai(const char *host, const char *port)
{
    struct addrinfo hints, *res, *p;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    if (getaddrinfo(host, port, &hints, &res))
        return -1;
    int n = 0;
    for (p = res; p; p = p->ai_next)
        n += p->ai_family;
    freeaddrinfo(res);
    return n;
}

__attribute__((noinline)) int install(int sig, void (*handler)(int))
{
    struct sigaction act;
    act.sa_handler = handler;
    act.sa_flags = SA_RESTART;
    sigemptyset(&act.sa_mask);
    return sigaction(sig, &act, NULL);
}

__attribute__((noinline)) int readable(int fd)
{
    struct pollfd pfd;
    pfd.fd = fd;
    pfd.events = POLLIN;
    if (poll(&pfd, 1, 0) != 1)
        return 0;
    return pfd.revents & POLLIN;
}

__attribute__((noinline)) int machine_len(void)
{
    struct utsname u;
    if (uname(&u))
        return -1;
    return (int)strlen(u.machine);
}

__attribute__((noinline)) int alpha_count(const char *s)
{
    int n = 0;
    for (; *s; s++)
        n += isalpha((unsigned char)*s) != 0;
    return n;
}

int main(int argc, char **argv)
{
    return count_ai(argv[0], "80") + install(1, 0) + readable(0) + machine_len() + alpha_count(argv[0]);
}
