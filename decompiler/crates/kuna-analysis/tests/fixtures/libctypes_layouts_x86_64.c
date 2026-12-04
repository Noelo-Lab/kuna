/* Fixture for the third round of `libctypes glibc` layouts
 * (tests/stages/kuna-libctypes.xml, passes 15, 16 and 19, and the kuna-cli
 * round trip `a_read_through_a_libc_record_without_members_round_trips`).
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
 *   - `alpha_count` reads the `__ctype_b_loc` class table;
 *   - `port_of` and `scope_of` read a `sockaddr_in` and a `sockaddr_in6`
 *     through `ai_addr`, a `struct sockaddr *` the table names but does not
 *     lay out; `scope_of` reads past the 16 bytes of a `struct sockaddr`.
 */
#define _GNU_SOURCE
#include <ctype.h>
#include <netdb.h>
#include <poll.h>
#include <signal.h>
#include <string.h>
#include <netinet/in.h>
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

__attribute__((noinline)) int port_of(const char *host, const char *port)
{
    struct addrinfo hints, *res;
    memset(&hints, 0, sizeof hints);
    hints.ai_flags = AI_NUMERICHOST | AI_NUMERICSERV;
    if (getaddrinfo(host, port, &hints, &res))
        return -1;
    int r = ntohs(((struct sockaddr_in *)res->ai_addr)->sin_port);
    freeaddrinfo(res);
    return r;
}

__attribute__((noinline)) long scope_of(const char *host)
{
    struct addrinfo hints, *res;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_INET6;
    hints.ai_flags = AI_NUMERICHOST;
    if (getaddrinfo(host, NULL, &hints, &res))
        return -1;
    struct sockaddr_in6 *s6 = (struct sockaddr_in6 *)res->ai_addr;
    long r = (long)s6->sin6_scope_id << 32 | s6->sin6_addr.s6_addr[15] << 8 | s6->sin6_addr.s6_addr[0];
    freeaddrinfo(res);
    return r;
}

int main(int argc, char **argv)
{
    return count_ai(argv[0], "80") + install(1, 0) + readable(0) + machine_len() + alpha_count(argv[0]) + port_of("127.0.0.1", "8080") + (int)scope_of("fe80::1%3");
}
